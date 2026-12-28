// SPDX-License-Identifier: GPL-3.0-or-later
//! LDR-3: single-part, host-rate adaptation of gpasquero's rusted-moog
//! (4eb89e6, MIT, see ../LICENSE-rusted-moog.txt). Rusty supplies MIDI,
//! scheduling, parameter mailboxes and project state. No standalone I/O.
mod voice;
use super::{Instrument, MAX_NATIVE_PARAMS, NativeDevice, NativeParamHandle, ParamFeed};
use daw_core::native_params::ladder as spec;
use spec::choice;
use std::f32::consts::TAU;
use voice::{Tables, Voice, random};

// About -400 dBFS: settle silent recurrences before subnormal arithmetic.
const QUIET_TAIL: f32 = 1e-20;

#[derive(Debug)]
struct Osc {
    wave: usize,
    ratio: f32,
    level: f32,
}
#[derive(Debug)]
struct Patch {
    inv_rate: f32,
    oscs: [Osc; 3],
    noise: f32,
    pink: bool,
    cutoff: f32,
    resonance: f32,
    contour: f32,
    tracking: f32,
    amp: [f32; 4],
    sweep: [f32; 4],
    level: f32,
    glide: usize,
    glide_coeff: f32,
    shape: usize,
    inc: f32,
    depth: f32,
    dest: usize,
    sync: bool,
    order: usize,
    octaves: usize,
    step: f32,
    gate: f32,
    hold: bool,
    chorus_inc: f32,
    depth_fx: f32,
    delay: f32,
    feedback: f32,
}
impl Patch {
    fn new(rate: f32, values: &[f32; MAX_NATIVE_PARAMS]) -> Self {
        let v = std::array::from_fn::<_, MAX_NATIVE_PARAMS, _>(|i| {
            if values[i].is_finite() {
                values[i].clamp(0., 1.)
            } else {
                spec::PRESETS[0].values[i]
            }
        });
        let env = |i: usize| {
            let speed = |x: f32| 1. / (rate * spec::seconds(x).max(0.001));
            [
                speed(v[i]),
                speed(v[i + 1]) * (1. - v[i + 2]),
                v[i + 2],
                1. - speed(v[i + 3]),
            ]
        };
        Self {
            inv_rate: 1. / rate,
            oscs: std::array::from_fn(|i| {
                let k = 4 + 4 * i;
                let oct = choice(v[k + 1], 4) as f32 - 2.;
                let semi = choice(v[k + 2], 24) as f32 - 12.;
                let cents = 100. * v[k + 3] - 50.;
                Osc {
                    wave: choice(v[k], 3),
                    ratio: (oct + semi / 12. + cents / 1200.).exp2(),
                    level: v[16 + i],
                }
            }),
            cutoff: spec::cutoff(v[0]),
            resonance: v[1],
            contour: spec::contour(v[2]),
            tracking: v[3],
            noise: v[19],
            pink: v[20] >= 0.5,
            level: v[21],
            glide: choice(v[22], 2),
            glide_coeff: if v[23] == 0. || v[22] < 0.25 {
                1.
            } else {
                1. - (-1. / (v[23] * v[23] * rate)).exp()
            },
            amp: env(24),
            sweep: env(28),
            shape: choice(v[32], 3),
            inc: spec::lfo_rate(v[33]) / rate,
            depth: v[34],
            dest: choice(v[35], 2),
            sync: v[36] >= 0.5,
            order: choice(v[37], 4),
            octaves: 1 + choice(v[38], 3),
            step: spec::arp_rate(v[39]) / rate,
            gate: v[40],
            hold: v[41] >= 0.5,
            chorus_inc: spec::chorus_rate(v[42]) / rate,
            depth_fx: v[43],
            delay: spec::delay(v[44]) * rate,
            feedback: v[45] * 0.92,
        }
    }
}

#[derive(Debug)]
struct Line {
    buf: Vec<f32>,
    write: usize,
    valid: usize,
}
impl Line {
    fn new(size: f32) -> Self {
        Self {
            buf: vec![0.; size.ceil() as usize + 4],
            write: 0,
            valid: 0,
        }
    }
    fn reset(&mut self) {
        self.write = 0;
        self.valid = 0;
    }
    fn tick(&mut self, x: f32, delay: f32, feedback: f32) -> f32 {
        let n = self.buf.len();
        let k = delay as usize;
        let get = |back| {
            if back > self.valid {
                0.
            } else {
                self.buf[(self.write + n - back) % n]
            }
        };
        let y = get(k) * (1. - delay.fract()) + get(k + 1) * delay.fract();
        // Clear what goes back into the delay; a rounded subnormal could
        // otherwise keep circulating indefinitely after the input goes quiet.
        let tail = if x == 0.0 && y.abs() < QUIET_TAIL {
            0.0
        } else {
            y
        };
        self.buf[self.write] = x + tail * feedback;
        self.write = (self.write + 1) % n;
        self.valid = (self.valid + 1).min(n);
        y
    }
}

// One bit per physical key. Enumerate virtual octaves only at step boundaries,
// avoiding the upstream Vec rebuild on every chord, mode or range change.
#[derive(Debug, Default)]
struct Arp {
    chord: u128,
    current: Option<u8>,
    phase: f32,
    index: usize,
    seed: u32,
    velocity: u8,
}
impl Arp {
    fn start(&mut self, keys: u128, velocity: u8) {
        *self = Self {
            chord: keys,
            phase: 1.,
            velocity,
            seed: 0x9E37_79B9,
            ..Self::default()
        };
    }
    fn next(&mut self, p: &Patch) -> Option<u8> {
        let mut keys = [0_u128; 4];
        let mut count = 0;
        for (oct, set) in keys.iter_mut().take(p.octaves).enumerate() {
            *set = self.chord << (oct * 12);
            count += set.count_ones() as usize;
        }
        if count == 0 {
            return None;
        }
        let mut i = match p.order {
            2 => count - 1 - self.index % count,
            3 if count > 1 => {
                let period = 2 * (count - 1);
                let x = self.index % period;
                x.min(period - x)
            }
            4 => random(&mut self.seed) as usize % count,
            _ => self.index % count,
        };
        self.index = self.index.wrapping_add(1);
        for mut set in keys {
            let len = set.count_ones() as usize;
            if i < len {
                for _ in 0..i {
                    set &= set - 1;
                }
                return Some(set.trailing_zeros() as u8);
            }
            i -= len;
        }
        None
    }
}
#[derive(Debug)]
pub(super) struct Ladder {
    feed: ParamFeed,
    rate: f32,
    patch: Patch,
    tables: &'static Tables,
    voices: [Voice; 8],
    age: u64,
    meter_clock: u8,
    keys: u128,
    presses: [u32; 128],
    pedal: bool,
    latched: u128,
    velocity: u8,
    last: Option<f32>,
    arp: Arp,
    bend: f32,
    wheel_position: u16,
    rpn: (u8, u8),
    bend_range: u8,
    volume: f32,
    wheel: f32,
    chorus: Line,
    delay: Line,
    phase: f32,
}
impl Ladder {
    pub(super) fn new(rate: f32, store: NativeParamHandle) -> Self {
        let rate = rate.min(768000.);
        let feed = ParamFeed::new(store);
        Self {
            patch: Patch::new(rate, &feed.values),
            feed,
            rate,
            tables: Tables::get(),
            voices: Default::default(),
            age: 0,
            meter_clock: 0,
            keys: 0,
            presses: [0; 128],
            pedal: false,
            latched: 0,
            velocity: 100,
            last: None,
            arp: Arp::default(),
            bend: 1.,
            wheel_position: 8192,
            rpn: (127, 127),
            bend_range: 2,
            volume: 1.,
            wheel: 0.,
            chorus: Line::new(rate * 0.02),
            delay: Line::new(rate * 1.2),
            phase: 0.,
        }
    }
    fn update(&mut self) {
        let old_order = self.patch.order;
        let hold = self.patch.hold;
        self.patch = Patch::new(self.rate, &self.feed.values);
        let keys = self.keys | self.latched;
        if (old_order == 0) != (self.patch.order == 0) {
            for voice in &mut self.voices {
                voice.release()
            }
            self.arp.start(keys, self.velocity);
            if self.patch.order == 0 {
                for note in 0..128 {
                    if keys & (1_u128 << note) != 0 {
                        self.trigger(note, self.velocity)
                    }
                }
            }
        } else if hold && !self.patch.hold && self.patch.order != 0 {
            self.arp.chord = keys;
        }
    }
    fn trigger(&mut self, note: u8, vel: u8) {
        self.age = self.age.wrapping_add(1);
        let legato = self.voices.iter().any(Voice::gated);
        let from = if self.patch.glide == 1 || (self.patch.glide == 2 && legato) {
            self.last
        } else {
            None
        };
        let slot = self
            .voices
            .iter_mut()
            .min_by_key(|v| {
                if v.active() && v.note == note {
                    (0, 0)
                } else if !v.active() {
                    (1, 0)
                } else {
                    (2, v.age)
                }
            })
            .expect("eight fixed voices");
        slot.start(note, vel, self.age, from, self.patch.sync);
        self.last = Some(440. * ((note as f32 - 69.) / 12.).exp2());
    }
    fn release(&mut self, note: u8) {
        for v in &mut self.voices {
            if v.note == note {
                v.release()
            }
        }
    }
    fn step_arp(&mut self) {
        if self.arp.current.is_some()
            && (self.arp.phase >= self.patch.gate || self.arp.chord == 0)
            && let Some(n) = self.arp.current.take()
        {
            self.release(n)
        }
        if self.arp.chord == 0 {
            return;
        }
        if self.arp.phase >= 1. {
            self.arp.phase -= 1.;
            if let Some(n) = self.arp.next(&self.patch) {
                self.trigger(n, self.arp.velocity);
                self.arp.current = Some(n);
            }
        }
        self.arp.phase += self.patch.step;
    }
    // MIDI All Sound Off stops the voices and their effects, keeping CC state.
    fn silence(&mut self) {
        let pedal = self.pedal;
        self.all_notes_off();
        self.pedal = pedal;
        self.voices = Default::default();
        self.age = 0;
        self.meter_clock = 0;
        self.feed
            .store
            .ladder_meter
            .store(0, std::sync::atomic::Ordering::Relaxed);
        self.phase = 0.;
        self.chorus.reset();
        self.delay.reset();
    }
    fn pedal_up(&mut self) {
        self.pedal = false;
        self.latched = 0;
        if self.patch.order == 0 {
            for voice in &mut self.voices {
                if self.keys & (1_u128 << voice.note) == 0 {
                    voice.release()
                }
            }
        } else if !self.patch.hold {
            self.arp.chord = self.keys;
        }
    }
    fn sample(&mut self) -> f32 {
        if self.feed.tick(1) {
            self.update()
        }
        if self.patch.order != 0 {
            self.step_arp()
        }
        let p = &self.patch;
        let mut x = 0.;
        for v in &mut self.voices {
            x += v.sample(p, self.tables, self.bend, self.wheel)
        }
        if self.meter_clock == 0 {
            let mut active = 0_u32;
            let mut newest = None;
            for v in self.voices.iter().filter(|v| v.active()) {
                active += 1;
                if newest.is_none_or(|(age, _)| v.age >= age) {
                    newest = Some((v.age, v.cutoff));
                }
            }
            let hz = newest.map_or(0, |(_, hz)| hz as u32);
            self.feed
                .store
                .ladder_meter
                .store((hz << 4) | active, std::sync::atomic::Ordering::Relaxed);
        }
        self.meter_clock = (self.meter_clock + 1) % 64;
        x *= p.level;
        let length = self.rate * (0.012 + 0.006 * p.depth_fx * (TAU * self.phase).sin());
        self.phase = if p.depth_fx > 0. {
            (self.phase + p.chorus_inc).fract()
        } else {
            0.
        };
        x += 0.5 * p.depth_fx * (self.chorus.tick(x, length, 0.) - x);
        x += 0.6 * p.feedback * self.delay.tick(x, p.delay, p.feedback);
        (x * 0.8).tanh() * self.volume
    }
}
// Parameter polling, arpeggiation and metering already advance one sample
// at a time inside `render`, independent of the length of the caller's span.
impl NativeDevice for Ladder {}

impl Instrument for Ladder {
    fn release_tail_frames(&self) -> u64 {
        (spec::tail_seconds(&self.feed.values) * self.rate).ceil() as u64
    }
    #[cfg(test)]
    fn effective_native_parameter(&self, param: usize) -> Option<f32> {
        self.feed.values.get(param).copied()
    }
    fn set_native_automation_frame(&mut self, values: &[Option<f32>]) {
        if self.feed.set_overrides(values) {
            self.update()
        }
    }
    fn manual_native_parameter(&self, param: usize) -> Option<f32> {
        self.feed.manual_parameter(param)
    }
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right) {
            *l = self.sample();
            *r = *l;
        }
    }
    fn note_on(&mut self, note: u8, vel: u8) {
        if note >= 128 {
            return;
        }
        if vel == 0 {
            return self.note_off(note);
        }
        let bit = 1_u128 << note;
        let count = &mut self.presses[usize::from(note)];
        *count = count.saturating_add(1);
        self.velocity = vel.min(127);
        if self.patch.order == 0 {
            self.trigger(note, self.velocity)
        } else if self.keys | self.latched == 0 {
            if let Some(n) = self.arp.current.take() {
                self.release(n)
            }
            self.arp.start(bit, self.velocity);
        } else {
            self.arp.chord |= bit;
            self.arp.velocity = self.velocity;
        }
        self.keys |= bit;
        self.latched &= !bit;
    }
    fn note_off(&mut self, note: u8) {
        if note >= 128 {
            return;
        }
        let bit = 1_u128 << note;
        if self.keys & bit == 0 {
            return;
        }
        let count = &mut self.presses[usize::from(note)];
        *count -= 1;
        if *count > 0 {
            return;
        }
        self.keys &= !bit;
        if self.pedal {
            self.latched |= bit;
        } else if self.patch.order == 0 {
            self.release(note)
        } else if !self.patch.hold {
            self.arp.chord &= !bit
        }
    }
    fn pitch_bend(&mut self, value: u16) {
        self.wheel_position = value.min(16383);
        self.bend =
            ((self.wheel_position as f32 - 8192.) * self.bend_range as f32 / (8192. * 12.)).exp2();
    }
    fn control_change(&mut self, controller: u8, value: u8) {
        match controller {
            1 => self.wheel = value.min(127) as f32 / 127.,
            6 if self.rpn == (0, 0) => {
                self.bend_range = value.min(48);
                self.pitch_bend(self.wheel_position);
            }
            7 => self.volume = (value.min(127) as f32 / 127.).powi(2),
            98 | 99 => self.rpn = (127, 127),
            100 => self.rpn.1 = value,
            101 => self.rpn.0 = value,
            64 if value >= 64 => self.pedal = true,
            64 => self.pedal_up(),
            120 => self.silence(),
            121 => {
                self.pedal_up();
                self.pitch_bend(8192);
                self.rpn = (127, 127);
                self.wheel = 0.;
            }
            123 => self.all_notes_off(),
            _ => {}
        }
    }
    fn program_change(&mut self, program: u8) {
        if let Some(preset) = spec::PRESETS.get(program as usize) {
            self.feed.load_preset(preset);
            self.update();
        }
    }
    fn all_notes_off(&mut self) {
        self.keys = 0;
        self.presses.fill(0);
        self.latched = 0;
        self.pedal = false;
        self.last = None;
        self.arp = Arp::default();
        for v in &mut self.voices {
            v.release()
        }
    }
    fn reset(&mut self) {
        self.silence();
        self.pedal = false;
        self.wheel = 0.;
        self.pitch_bend(8192);
        self.rpn = (127, 127);
    }
    fn reset_performance(&mut self) {
        self.reset()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn synth() -> Ladder {
        Ladder::new(
            48000.,
            super::super::NativeParamStore::new(spec::PRESETS[0].values),
        )
    }

    #[test]
    fn ladder_delay_tail_reaches_silence_before_the_next_transient() {
        let delay = 3.0;
        let feedback = 0.8;
        let mut line = Line::new(16.0);
        line.tick(1.0, delay, feedback);
        for _ in 0..1_999 {
            line.tick(0.0, delay, feedback);
        }
        let tail = [(); 3].map(|()| line.tick(0.0, delay, feedback));
        assert_eq!(tail, [0.0; 3]);
        let mut fresh = Line::new(16.0);
        for sample in 0..24 {
            let input = if sample == 0 { 0.25 } else { 0.0 };
            assert_eq!(
                line.tick(input, delay, feedback),
                fresh.tick(input, delay, feedback)
            );
        }
    }

    #[test]
    fn ladder_overlaps_release_only_after_last_note_off() {
        for arp in [false, true] {
            let mut s = synth();
            s.patch.order = usize::from(arp);
            s.note_on(60, 110);
            s.note_on(60, 120);
            s.note_off(60);
            assert!(s.voices.iter().any(Voice::gated) || s.arp.chord != 0);
            s.note_off(60);
            assert!(!s.voices.iter().any(Voice::gated) && s.arp.chord == 0);
            s.note_on(60, 110);
            s.all_notes_off();
            s.note_on(60, 110);
            s.note_off(60);
            assert_eq!(s.keys, 0);
        }
    }

    #[test]
    fn ladder_all_sound_off_preserves_controllers() {
        let mut s = synth();
        s.pitch_bend(15000);
        s.control_change(1, 127);
        s.control_change(64, 127);
        s.note_on(60, 100);
        s.control_change(120, 0);
        assert_eq!(s.sample(), 0.);
        assert!(s.pedal && s.wheel == 1. && s.wheel_position == 15000);
        s.reset();
        assert!(!s.pedal && s.wheel == 0. && s.wheel_position == 8192);
    }
}
