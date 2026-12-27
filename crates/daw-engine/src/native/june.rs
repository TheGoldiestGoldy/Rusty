// SPDX-License-Identifier: GPL-3.0-or-later
//! Original six-voice polysynth. See docs/JUNE_6.md for calibration assumptions.
use super::{Instrument, NativeParamHandle, ParamFeed};
use daw_core::native_params::june::*;
use std::f32::consts::{PI, TAU};

const VOICES: usize = 6;
const PERIOD: u8 = 8;

fn triangle(phase: f32) -> f32 {
    1.0 - 4.0 * (phase - 0.5).abs()
}
fn soft(x: f32) -> f32 {
    x / (1.0 + x * x).sqrt()
}
fn pole(hz: f32, sr: f32) -> f32 {
    1.0 - (-TAU * hz / sr).exp()
}
fn follow(z: &mut f32, x: f32, a: f32) -> f32 {
    *z += a * (x - *z);
    if z.abs() < 1e-20 {
        *z = 0.0;
    }
    *z
}

// Polynomial step correction at a discontinuity, in cycles.
fn blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let u = 1.0 - t / dt;
        -u * u
    } else if t > 1.0 - dt {
        let u = (t - 1.0) / dt + 1.0;
        u * u
    } else {
        0.0
    }
}
fn pulse(t: f32, dt: f32, w: f32) -> f32 {
    // Remove the comparator's DC term as width moves.
    let edge = if t < w { t + 1.0 - w } else { t - w };
    2.0 * (w - if t < w { 1.0 } else { 0.0 }) - blep(t, dt) + blep(edge, dt)
}

#[derive(Debug, Default)]
struct Filter {
    z: [f32; 4],
    g: f32,
    dg: f32,
}
impl Filter {
    fn tune(&mut self, f: f32, sr: f32) {
        let h = (PI * 0.5 * (f / sr).clamp(0.00001, 0.445)).tan();
        let g = h / (1.0 + h);
        if self.g == 0.0 {
            self.g = g;
        }
        self.dg = (g - self.g) / (2 * PERIOD) as f32;
    }
    fn process(&mut self, x: f32, k: f32) -> f32 {
        // Four trapezoidal one-poles. y4 = state + g^4 * input.
        // Close the instantaneous feedback loop at the input saturator.
        self.g += self.dg;
        let g = self.g;
        let [a, b, c, d] = self.z;
        let state = (1.0 - g) * (d + g * (c + g * (b + g * a)));
        let t = x - k * state;
        let gain = k * g * g * g * g;
        let u = t / (1.0 + gain);
        let s = 1.0 / (1.0 + u * u).sqrt();
        // One Newton correction to v + gain * soft(v) = t.
        let mut y = soft(u - (u + gain * u * s - t) / (1.0 + gain * s * s * s));
        for z in &mut self.z {
            let dv = (y - *z) * g;
            y = *z + dv;
            *z = y + dv;
        }
        y
    }
}

#[derive(Debug, Default)]
struct Voice {
    note: u8,
    down: bool,
    held: bool,
    active: bool,
    rising: bool,
    env: f32,
    amp: f32,
    last: f32,
    residual: f32,
    phase: f32,
    drift: f32,
    frequency: f32,
    dt: f32,
    filter: Filter,
}
impl Voice {
    fn initial(i: usize) -> Self {
        Self {
            phase: (0.377 * i as f32) % 2.0,
            drift: i as f32 / 6.0,
            frequency: 261.626,
            ..Self::default()
        }
    }
    fn start(&mut self, note: u8) {
        // Restart the contour even when a key is rearticulated or a pedal
        // voice is recycled. Fade the old sample separately to avoid a step.
        self.residual = if self.active { self.last } else { 0.0 };
        self.env = 0.0;
        self.amp = 0.0;
        self.filter = Filter::default();
        self.note = note;
        self.frequency = 440.0 * ((note as f32 - 69.0) / 12.0).exp2();
        self.down = true;
        self.held = true;
        self.active = true;
        self.rising = true;
    }
    fn render(&mut self, c: &Controls, refresh: bool, i: usize) -> f32 {
        let p = &c.p;
        let refresh = refresh || (self.active && self.filter.g == 0.0);
        if refresh {
            // One clock spans two ramp cycles. The low bit divides down to the sub.
            self.drift = (self.drift + (0.071 + 0.013 * i as f32) * PERIOD as f32 / c.sr).fract();
            let cents = p[DRIFT] * 8.0 * triangle(self.drift);
            self.dt = (self.frequency * c.pitch * (cents / 1200.0).exp2() / (2.0 * c.sr)).min(0.23);
        }
        if !self.active {
            self.phase += 2.0 * self.dt;
            if self.phase >= 2.0 {
                self.phase -= 2.0;
            }
            return 0.0;
        }
        if !self.held {
            self.env *= c.release;
        } else if self.rising {
            self.env += (1.2 - self.env) * c.attack;
            if self.env >= 1.0 {
                self.env = 1.0;
                self.rising = false;
            }
        } else {
            self.env += (p[SUSTAIN] - self.env) * c.decay;
        }
        let gate = p[GATE] >= 0.5;
        let target = if gate { f32::from(self.held) } else { self.env };
        follow(&mut self.amp, target, c.gate_slew);
        if !self.held && self.residual.abs() < 1e-5 && self.amp < 1e-5 && (gate || self.env < 1e-5)
        {
            self.active = false;
            self.env = 0.0;
            self.amp = 0.0;
            self.filter = Filter::default();
            return 0.0;
        }
        if refresh {
            let octaves =
                (self.note as f32 - 60.0) * p[KEY] / 12.0 + c.env_depth * self.env + c.filter_lfo;
            self.filter.tune(c.base * octaves.exp2(), c.sr);
        }
        let mut sample = 0.0;
        for _ in 0..2 {
            let t = self.phase.fract();
            let saw = 2.0 * t - 1.0 - blep(t, self.dt);
            let x = saw * p[SAW]
                + pulse(t, self.dt, c.width) * p[PULSE] * 0.64
                + pulse(0.5 * self.phase, 0.5 * self.dt, 0.5) * c.sub
                + c.noise;
            sample += self.filter.process(c.drive * x + c.seed, c.k);
            self.phase += self.dt;
            if self.phase >= 2.0 {
                self.phase -= 2.0;
            }
        }
        follow(&mut self.residual, 0.0, c.gate_slew);
        self.last = 0.5 * sample * self.amp + self.residual;
        self.last
    }
}

#[derive(Debug)]
struct Controls {
    sr: f32,
    p: [f32; COUNT],
    phase: f32,
    age: f32,
    wheel: f32,
    bend: f32,
    volume: f32,
    pitch: f32,
    width: f32,
    base: f32,
    k: f32,
    env_depth: f32,
    filter_lfo: f32,
    attack: f32,
    decay: f32,
    release: f32,
    gate_slew: f32,
    drive: f32,
    sub: f32,
    noise: f32,
    seed: f32,
}
impl Controls {
    fn new(sr: f32, p: [f32; COUNT]) -> Self {
        Self {
            sr,
            p,
            phase: 0.0,
            age: 0.0,
            wheel: 0.0,
            bend: 0.0,
            volume: 1.0,
            pitch: 1.0,
            width: 0.5,
            base: 0.0,
            k: 0.0,
            env_depth: 0.0,
            filter_lfo: 0.0,
            attack: 0.0,
            decay: 0.0,
            release: 0.0,
            gate_slew: pole(440.0, sr),
            drive: 0.0,
            sub: 0.0,
            noise: 0.0,
            seed: 0.0,
        }
    }
    fn update(&mut self, values: &[f32; COUNT]) {
        let dt = PERIOD as f32 / self.sr;
        let slew = 1.0 - (-dt / 0.004).exp();
        for (i, (dst, &src)) in self.p.iter_mut().zip(values).enumerate() {
            if (i >= RANGE && !matches!(i, PULSE | SAW | SUB_ON))
                || i == HP
                || (src - *dst).abs() < 1e-5
            {
                *dst = src;
            } else {
                *dst += slew * (src - *dst);
            }
        }
        let p = &self.p;
        self.phase = (self.phase + dt * rate(p[RATE])).fract();
        self.age = (self.age + dt).min(10.0);
        let delay = lfo_delay(p[DELAY]);
        let fade = ((self.age - delay) / (0.02 + delay * 0.55)).clamp(0.0, 1.0);
        let lfo = triangle(self.phase) * fade;
        let vibrato = p[PITCH] * p[PITCH] * 2.0 + self.wheel * 0.5;
        self.pitch =
            [0.5, 1.0, 2.0][step(p[RANGE], 2)] * ((self.bend + lfo * vibrato) / 12.0).exp2();
        self.width = 0.5 - 0.47 * p[PWM] * if p[PWM_LFO] >= 0.5 { lfo } else { 1.0 };
        self.base = cutoff(p[CUT]);
        self.k = 4.36 * p[RES];
        self.env_depth = if p[INVERT] >= 0.5 { -6.0 } else { 6.0 } * p[ENV];
        self.filter_lfo = lfo * 3.5 * p[LFO];
        self.attack = 1.0 - (-6.0_f32.ln() / (self.sr * attack(p[ATTACK]))).exp();
        self.decay = 1.0 - (-6.908 / (self.sr * fall(p[DECAY]))).exp();
        self.release = (-6.908 / (self.sr * fall(p[RELEASE]))).exp();
        self.drive = 0.36 * 10.0_f32.powf(0.6 * p[DRIVE]);
        self.sub = p[SUB] * p[SUB_ON] * 0.74;
    }
}

// Complementary clocks, a shared band-limited delay line and two reconstruction
// filters. The line is allocated only at graph build. Reset invalidates history
// without touching the old samples.
#[derive(Debug)]
struct Output {
    line: Vec<f32>,
    head: usize,
    valid: usize,
    phase: f32,
    input: f32,
    wet: [f32; 2],
    mix: f32,
    hp: [f32; 3],
    hp_a: [f32; 3],
    hp_mix: [f32; 4],
    tone: f32,
    tone_a: f32,
    bbd: f32,
    slew: f32,
}
impl Output {
    fn new(sr: f32, p: &[f32; COUNT]) -> Self {
        let mut out = Self {
            line: vec![0.0; (sr * 0.008) as usize + 4],
            head: 0,
            valid: 0,
            phase: 0.0,
            input: 0.0,
            wet: [0.0; 2],
            mix: 0.0,
            hp: [0.0; 3],
            hp_a: [pole(105.0, sr), pole(220.0, sr), pole(700.0, sr)],
            hp_mix: [0.0; 4],
            tone: 0.0,
            tone_a: pole(3100.0, sr),
            bbd: pole(6800.0, sr),
            slew: pole(45.0, sr),
        };
        out.clear(p);
        out
    }
    fn clear(&mut self, p: &[f32; COUNT]) {
        self.head = 0;
        self.valid = 0;
        self.phase = 0.0;
        self.input = 0.0;
        self.wet = [0.0; 2];
        self.mix = f32::from(step(p[CHORUS], 2) > 0);
        self.hp = [0.0; 3];
        self.hp_mix = [0.0; 4];
        self.hp_mix[step(p[HP], 3)] = 1.0;
        self.tone = 0.0;
    }
    fn tap(&self, d: f32) -> f32 {
        let offset = d as usize;
        if self.valid <= offset + 1 {
            return 0.0;
        }
        let n = self.line.len();
        let i = (self.head + n - offset) % n;
        let prev = if i == 0 { n - 1 } else { i - 1 };
        self.line[i] + (self.line[prev] - self.line[i]) * d.fract()
    }
    fn process(&mut self, x: f32, c: &Controls) -> [f32; 2] {
        let p = &c.p;
        let pos = step(p[HP], 3);
        for (z, a) in self.hp.iter_mut().zip(self.hp_a) {
            follow(z, x, a);
        }
        let mut dry = 0.0;
        for (i, v) in [x + 0.86 * self.hp[0], x, x - self.hp[1], x - self.hp[2]]
            .into_iter()
            .enumerate()
        {
            dry += v * follow(&mut self.hp_mix[i], f32::from(i == pos), self.slew);
        }
        dry += (dry - follow(&mut self.tone, dry, self.tone_a)) * (p[AIR] - 0.5) * 1.3;
        let mode = step(p[CHORUS], 2);
        let mix = follow(&mut self.mix, f32::from(mode != 0), self.slew);
        let speed = if mode == 2 { 0.86 } else { 0.51 };
        self.phase = (self.phase + speed / c.sr).fract();
        self.line[self.head] = follow(&mut self.input, soft(dry), self.bbd);
        self.valid = (self.valid + 1).min(self.line.len());
        let motion = triangle(self.phase) * 0.39;
        for (i, clock) in [1.0 + motion, 1.0 - motion].into_iter().enumerate() {
            let delayed = self.tap(c.sr * 0.00345 / clock);
            follow(&mut self.wet[i], delayed, self.bbd);
        }
        self.head = (self.head + 1) % self.line.len();
        let mid = dry * (1.0 - 0.24 * mix) + 0.30 * mix * (self.wet[0] + self.wet[1]);
        let side = 0.30 * mix * (self.wet[0] - self.wet[1]) * p[WIDTH] * 1.8;
        [soft(mid + side), soft(mid - side)]
    }
}

#[derive(Debug)]
pub(super) struct June {
    feed: ParamFeed,
    voices: [Voice; VOICES],
    controls: Controls,
    out: Output,
    tick: u8,
    rng: u32,
    pedal: bool,
    next: usize,
}

// Project loading already sanitizes these. Also defend the public engine
// factory and graph-local overrides before a bad value reaches any integrator.
fn sanitize(feed: &mut ParamFeed) {
    for (x, &fallback) in feed.values.iter_mut().zip(DEFAULT_VALUES) {
        *x = if x.is_finite() {
            x.clamp(0.0, 1.0)
        } else {
            fallback
        };
    }
    // Quantize the switch target *before* the 4 ms anti-click slew.
    for index in [PULSE, SAW, SUB_ON] {
        feed.values[index] = f32::from(feed.values[index] >= 0.5);
    }
}

// The shared parameter mailbox also serves instruments with larger banks.
fn june_values(feed: &ParamFeed) -> &[f32; COUNT] {
    feed.values.first_chunk().expect("JUNE-6 fits its mailbox")
}

const SEED: u32 = 0x6a75_6e65;
impl June {
    pub(super) fn new(sr: f32, store: NativeParamHandle) -> Self {
        let mut feed = ParamFeed::new(store);
        sanitize(&mut feed);
        let sr = sr.clamp(8000.0, 384000.0);
        Self {
            voices: std::array::from_fn(Voice::initial),
            controls: Controls::new(sr, *june_values(&feed)),
            out: Output::new(sr, june_values(&feed)),
            feed,
            tick: 0,
            rng: SEED,
            pedal: false,
            next: 0,
        }
    }
    fn sustain(&mut self, on: bool) {
        self.pedal = on;
        if !on {
            for v in &mut self.voices {
                v.held = v.down;
            }
        }
    }
}
impl super::NativeDevice for June {}

impl Instrument for June {
    fn release_tail_frames(&self) -> u64 {
        tail_frames(
            self.controls.sr,
            self.feed.values[RELEASE],
            self.feed.values[GATE] < 0.5,
        )
    }
    #[cfg(test)]
    fn effective_native_parameter(&self, param: usize) -> Option<f32> {
        self.feed.values.get(param).copied()
    }
    fn set_native_automation_frame(&mut self, values: &[Option<f32>]) {
        if self.feed.set_overrides(values) {
            sanitize(&mut self.feed);
        }
    }
    fn manual_native_parameter(&self, param: usize) -> Option<f32> {
        self.feed.manual_parameter(param)
    }
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right) {
            if self.feed.tick(1) {
                sanitize(&mut self.feed);
            }
            let refresh = self.tick == 0;
            self.tick = (self.tick + 1) % PERIOD;
            let c = &mut self.controls;
            if refresh {
                c.update(june_values(&self.feed));
            }
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 17;
            self.rng ^= self.rng << 5;
            let white = self.rng as i32 as f32 / 2147483648.0;
            c.noise = white * c.p[NOISE] * 1.1;
            c.seed = if c.k >= 4.0 { white * 1e-5 } else { 0.0 };
            let mut sum = 0.0;
            for (i, v) in self.voices.iter_mut().enumerate() {
                sum += v.render(c, refresh, i);
            }
            let x = sum * c.p[LEVEL] * c.volume * 0.68;
            [*l, *r] = self.out.process(x, c);
        }
    }
    fn note_on(&mut self, note: u8, velocity: u8) {
        if velocity == 0 {
            return self.note_off(note);
        }
        if !self.voices.iter().any(|v| v.down) {
            self.controls.age = 0.0;
        }
        // Re-articulate the same key. Prefer a resting voice, then the quietest
        // release, then a pedalled key. Never take one of six physically held keys.
        let index = self
            .voices
            .iter()
            .position(|v| v.active && v.note == note)
            .or_else(|| {
                (0..VOICES)
                    .map(|i| (self.next + i) % VOICES)
                    .filter(|&i| !self.voices[i].down)
                    .min_by(|&a, &b| {
                        let weight = |v: &Voice| {
                            if !v.active {
                                -1.0
                            } else {
                                v.amp + 2.0 * f32::from(v.held)
                            }
                        };
                        weight(&self.voices[a]).total_cmp(&weight(&self.voices[b]))
                    })
            });
        if let Some(i) = index {
            self.voices[i].start(note);
            self.next = (i + 1) % VOICES;
        }
    }
    fn note_off(&mut self, note: u8) {
        for v in &mut self.voices {
            if v.note == note && v.down {
                v.down = false;
                v.held = self.pedal;
            }
        }
    }
    fn pitch_bend(&mut self, value: u16) {
        self.controls.bend = (value.min(16383) as f32 - 8192.0) / 4096.0;
    }
    fn control_change(&mut self, controller: u8, value: u8) {
        match controller {
            1 => self.controls.wheel = value.min(127) as f32 / 127.0,
            7 => self.controls.volume = value.min(127) as f32 / 127.0,
            64 => self.sustain(value >= 64),
            120 => self.all_notes_off(),
            121 => {
                self.sustain(false);
                self.controls.wheel = 0.0;
                self.controls.bend = 0.0;
                self.controls.volume = 1.0;
            }
            123 => {
                for v in &mut self.voices {
                    v.down = false;
                    v.held &= self.pedal;
                }
            }
            _ => {}
        }
    }
    fn program_change(&mut self, program: u8) {
        if let Some(p) = PRESETS.get(program as usize) {
            self.feed.load_preset(p);
            sanitize(&mut self.feed);
        }
    }
    fn all_notes_off(&mut self) {
        self.voices = std::array::from_fn(Voice::initial);
        self.out.clear(june_values(&self.feed));
        self.pedal = false;
        self.next = 0;
        self.tick = 0;
    }
    fn reset(&mut self) {
        self.reset_performance();
    }
    fn reset_performance(&mut self) {
        self.all_notes_off();
        self.rng = SEED;
        self.controls = Controls::new(self.controls.sr, *june_values(&self.feed));
    }
}

#[cfg(test)]
#[path = "june_tests.rs"]
mod tests;
