// SPDX-License-Identifier: GPL-3.0-or-later
//! Rusty Tines 73. jRhodes3d samples by Jeffrey Learman, CC BY 4.0.
//! https://github.com/sfzinstruments/jlearman.jRhodes3d
//! Key ranges and crossfades adapted from his CC0 stereo mapping.
use super::{NativeParamHandle, ParamFeed};
use crate::instruments::Instrument;
use daw_core::native_params::tines::*;
use daw_tines_pcm::PCM;
use std::{f32::consts::TAU, hint::black_box, sync::Once};

#[cfg(test)]
#[path = "tines_tests.rs"]
mod tests;

const TAIL_SECONDS: f32 = 4.;
const ROOTS: [u8; 15] = [29, 35, 40, 45, 50, 55, 59, 62, 65, 71, 76, 81, 86, 91, 96];
const TOPS: [u8; 15] = [32, 37, 42, 47, 52, 57, 60, 63, 68, 73, 78, 83, 88, 93, 108];
const LAYERS: [(f32, f32); 4] = [(25., 60.), (61., 84.), (85., 103.), (104., 119.)];

/// The recordings are paged in from the executable on first use. Touch every
/// page once on a helper thread, so the first strikes don't wait for the disk
/// inside the audio callback.
fn warm_samples() {
    static WARM: Once = Once::new();
    WARM.call_once(|| {
        // Without the thread, only the first strikes are slower.
        let _ = std::thread::Builder::new()
            .name("tines-warm".into())
            .spawn(|| {
                for page in PCM.chunks(4096) {
                    black_box(page[0]);
                }
            });
    });
}

fn sample(zone: usize, layer: usize) -> &'static [u8] {
    let i = (layer * 15 + zone) * 8;
    let offset = |n: usize| u32::from_le_bytes(PCM[n..n + 4].try_into().unwrap()) as usize;
    &PCM[offset(i)..offset(i + 4)]
}

/// How alike a region and the one a layer above it are, measured at build time.
fn correlation(zone: usize, layer: usize) -> f32 {
    let i = 75 * 8 + (layer * 15 + zone) * 4;
    f32::from_le_bytes(PCM[i..i + 4].try_into().unwrap())
}

type Pair = [f32; 2];

/// Rusty's audio threads keep subnormals, which are slow on many processors,
/// so decaying filter states have to be put to rest by hand.
fn settle(x: f32) -> f32 {
    if x.abs() < 1e-18 { 0. } else { x }
}

/// One step of a click-free glide that arrives exactly.
fn glide(x: &mut f32, target: f32, slew: f32) {
    let distance = target - *x;
    *x = if distance.abs() < 1e-6 {
        target
    } else {
        *x + slew * distance
    };
}

#[derive(Clone, Copy)]
struct Layer {
    bytes: &'static [u8],
    gain: f32,
}
impl Layer {
    fn read(self, i: usize, frac: f32) -> Pair {
        let Some(data) = self.bytes.get(i..i + 8) else {
            return [0.; 2];
        };
        let read = |n: usize| i16::from_le_bytes([data[n], data[n + 1]]) as f32;
        let channel = |n| {
            let a = read(n);
            self.gain * (a + (read(n + 4) - a) * frac)
        };
        [channel(0), channel(2)]
    }
}

#[derive(Clone, Copy)]
struct Voice {
    layers: [Layer; 2],
    key: u8,
    down: bool,
    choked: bool,
    pos: f64,
    step: f64,
    env: f32,
    damping: f32,
    attack: f32,
    low: Pair,
    last: Pair,
    knock: f32,
    knock_low: f32,
    noise: u32,
}

impl Voice {
    fn strike(key: u8, vel: u8, p: &[f32], rate: f32) -> Self {
        let zone = TOPS.partition_point(|&top| top < key).min(14);
        let touch = (vel as f32 / 127.).clamp(0., 1.);
        let intensity = (touch - 0.75) * (2. * p[VELOCITY]) + 0.75;
        let v = (127. * intensity + 64. * (p[BARK] - 0.5)).clamp(1., 127.);
        let band = LAYERS.partition_point(|&(_, end)| v >= end);
        let blend = LAYERS
            .get(band)
            .map_or(0., |&(lo, hi)| ((v - lo) / (hi - lo)).max(0.));
        // Neighbouring layers are anything from unrelated to almost the same
        // wave. Scale the pair so the power holds steady across a crossfade.
        let rest = 1. - blend;
        let alike = correlation(zone, band);
        let norm = (rest * rest + blend * blend + 2. * alike * rest * blend)
            .sqrt()
            .recip();
        let damp_seconds = match zone {
            0..=2 => 0.5,
            3..=6 => 0.4,
            7..=11 => 0.3,
            _ => 0.2,
        };
        let velocity = touch.powf(3.0 * p[VELOCITY]);
        Self {
            layers: [
                Layer {
                    bytes: sample(zone, band),
                    gain: rest * norm / 32768.,
                },
                Layer {
                    bytes: sample(zone, (band + 1).min(4)),
                    gain: blend * norm / 32768.,
                },
            ],
            key,
            down: true,
            choked: false,
            pos: 0.,
            step: 44100.0 / f64::from(rate)
                * 2f64.powf((f64::from(key) - f64::from(ROOTS[zone])) / 12.),
            env: velocity,
            damping: 6.908 / (damp_seconds * rate),
            attack: 1.,
            low: [0.; 2],
            last: [0.; 2],
            knock: 0.,
            knock_low: 0.,
            noise: 1 + u32::from(key) * 107 + u32::from(vel),
        }
    }

    fn lift(&mut self) {
        if self.down {
            self.down = false;
            self.knock = self.env.sqrt() * 0.16;
        }
    }

    /// The same tine struck again, or All Sound Off: fade out in milliseconds,
    /// whatever the pedal does, and without the release knock.
    fn choke(&mut self) {
        self.down = false;
        self.choked = true;
    }

    fn next(&mut self, piano: &Action) -> Pair {
        let i = self.pos as usize * 4;
        let frac = self.pos.fract() as f32;
        let mut frame = self.layers[0].read(i, frac);
        if self.layers[1].gain > 0. {
            let other = self.layers[1].read(i, frac);
            frame[0] += other[0];
            frame[1] += other[1];
        }
        self.pos += self.step * piano.bend;
        let mut noise = 0.;
        if self.knock > 0.000001 {
            self.noise = self.noise.wrapping_mul(1664525).wrapping_add(1013904223);
            let white = self.noise as i32 as f32 / i32::MAX as f32;
            self.knock_low += piano.knock_filter * (white - self.knock_low);
            noise = self.knock_low * self.knock * piano.noise;
            self.knock *= piano.knock_decay;
        }
        for (x, lo) in frame.iter_mut().zip(&mut self.low) {
            *lo = settle(*lo + piano.filter * (*x - *lo));
            *x = (*x + (*x - *lo) * self.attack * piano.bell) * self.env + noise;
        }
        self.attack = settle(self.attack * piano.attack_decay);
        self.env *= piano.decay;
        if !self.down {
            self.env *= 1. - self.damping * piano.damper;
        }
        if self.choked {
            self.env *= piano.choke;
        }
        if i + 8 >= self.layers[0].bytes.len().max(self.layers[1].bytes.len()) {
            self.env = 0.;
        }
        self.last = frame;
        frame
    }
}

struct Action {
    bend: f64,
    filter: f32,
    attack_decay: f32,
    knock_filter: f32,
    knock_decay: f32,
    bell: f32,
    noise: f32,
    decay: f32,
    damper: f32,
    choke: f32,
}

// A short all-pass cascade disperses the attack before two unequal,
// cross-fed delay lines. The feedback loop loses highs on every trip.
#[derive(Debug)]
struct Spring {
    line: Vec<f32>,
    head: usize,
    dispersion: [f32; 12],
    low: f32,
    damp: f32,
}
impl Spring {
    fn new(rate: f32, seconds: f32) -> Self {
        Self {
            line: vec![0.; (rate * seconds) as usize],
            head: 0,
            dispersion: [0.; 12],
            low: 0.,
            damp: pole(rate, 3800.),
        }
    }
    fn clear(&mut self) {
        self.line.fill(0.);
        self.head = 0;
        self.dispersion.fill(0.);
        self.low = 0.;
    }
    fn process(&mut self, input: f32) -> f32 {
        let echo = self.line[self.head];
        self.low = settle(self.low + self.damp * (echo - self.low));
        let mut x = input + 0.74 * self.low;
        for (i, z) in self.dispersion.iter_mut().enumerate() {
            let g = 0.52 + 0.032 * i as f32;
            let y = *z - g * x;
            *z = settle(x + g * y);
            x = y;
        }
        self.line[self.head] = settle(x);
        self.head = (self.head + 1) % self.line.len();
        echo
    }
}

fn pole(rate: f32, hz: f32) -> f32 {
    1. - (-TAU * hz / rate).exp()
}

#[derive(Default)]
struct Amp {
    low: f32,
    mid: f32,
    high: f32,
    dc: f32,
}
impl Amp {
    fn process(&mut self, mut x: f32, eq: &Eq, p: &[f32]) -> f32 {
        // Smooth one-sided pickup nonlinearity. Remove the resulting DC.
        x += p[PICKUP] * 0.55 * x.abs() * x.abs().min(1.);
        self.dc = settle(self.dc + eq.dc * (x - self.dc));
        x -= self.dc;
        self.mid = settle(self.mid + eq.mid * (x - self.mid));
        x += (p[TONE] - 0.5) * 1.6 * (x - 2. * self.mid);
        self.low = settle(self.low + eq.low * (x - self.low));
        self.high = settle(self.high + eq.high * (x - self.high));
        x += eq.bass * self.low + eq.treble * (x - self.high);
        let drive = p[DRIVE];
        let hot = x * (1. + 5. * drive);
        x + drive * (hot.tanh() * 0.83 - x)
    }
}
struct Eq {
    low: f32,
    mid: f32,
    high: f32,
    dc: f32,
    bass: f32,
    treble: f32,
}

pub(super) struct Tines {
    feed: ParamFeed,
    smooth: [f32; 16],
    slew: f32,
    rate: f32,
    voices: [Option<Voice>; 32],
    residual: Pair,
    action: Action,
    pedal: u8,
    volume: f32,
    wheel: f32,
    // The pitch wheel from -1 to 1, its range in semitones and the RPN that
    // the next data entry addresses.
    bend_wheel: f64,
    bend_range: u8,
    rpn: (u8, u8),
    // What is heard now, gliding towards the two controllers above.
    volume_now: f32,
    wheel_now: f32,
    phase: f32,
    amp: [Amp; 2],
    eq: Eq,
    tank: [Spring; 2],
    tail: usize,
    // Frames left of the spring's fade after All Sound Off.
    hush: usize,
}
impl std::fmt::Debug for Tines {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tines")
            .field("rate", &self.rate)
            .finish_non_exhaustive()
    }
}
impl Tines {
    pub(super) fn new(rate: f32, store: NativeParamHandle) -> Self {
        warm_samples();
        let feed = ParamFeed::new(store);
        Self {
            smooth: std::array::from_fn(|i| feed.values[i]),
            feed,
            rate,
            slew: pole(rate, 50.),
            voices: [None; 32],
            residual: [0.; 2],
            action: Action {
                bend: 1.,
                filter: pole(rate, 1500.),
                attack_decay: (-12. / rate).exp(),
                knock_filter: pole(rate, 850.),
                knock_decay: (-120. / rate).exp(),
                bell: 0.,
                noise: 0.,
                decay: 1.,
                damper: 1.,
                // 60 dB down in 10 ms.
                choke: (-690.8 / rate).exp(),
            },
            pedal: 0,
            volume: 1.,
            wheel: 0.,
            bend_wheel: 0.,
            bend_range: 2,
            rpn: (127, 127),
            volume_now: 1.,
            wheel_now: 0.,
            phase: 0.,
            amp: Default::default(),
            eq: Eq {
                low: pole(rate, 230.),
                mid: pole(rate, 950.),
                high: pole(rate, 2900.),
                dc: pole(rate, 12.),
                bass: 0.,
                treble: 0.,
            },
            tank: [Spring::new(rate, 0.0413), Spring::new(rate, 0.0531)],
            tail: 0,
            hush: 0,
        }
    }

    fn retune(&mut self) {
        self.action.bend = 2f64.powf(self.bend_wheel * f64::from(self.bend_range) / 12.);
    }

    // Long enough for the choked voices to end before the spring is emptied.
    fn hush_frames(&self) -> usize {
        (self.rate * 0.05) as usize
    }

    fn clear(&mut self) {
        self.voices.fill(None);
        self.residual = [0.; 2];
        self.amp = Default::default();
        for tank in &mut self.tank {
            tank.clear();
        }
        self.tail = 0;
        self.hush = 0;
        self.phase = 0.;
        self.smooth.copy_from_slice(&self.feed.values[..16]);
    }

    fn frame(&mut self) -> Pair {
        for (x, &target) in self.smooth.iter_mut().zip(&self.feed.values) {
            glide(x, target, self.slew);
        }
        glide(&mut self.volume_now, self.volume, self.slew);
        glide(&mut self.wheel_now, self.wheel, self.slew);
        let p = &self.smooth;
        let active = self.voices.iter().any(Option::is_some);
        if active {
            self.tail = (self.rate * TAIL_SECONDS) as usize;
        } else if self.tail == 0 {
            return [0.; 2];
        } else {
            self.tail -= 1;
        }
        self.action.bell = 2. * (p[BELL] - 0.5);
        self.action.noise = p[NOISE];
        self.action.decay = 1. - 9. * (1. - p[DECAY]).powi(2) / self.rate;
        self.action.damper = (1. - (self.pedal as f32 / 64.).min(1.)) / release_scale(p[RELEASE]);
        let mut mix = self.residual;
        for x in &mut self.residual {
            *x = settle(*x * 0.95);
        }
        for slot in &mut self.voices {
            if let Some(voice) = slot {
                let frame = voice.next(&self.action);
                mix[0] += frame[0];
                mix[1] += frame[1];
                if voice.env < 1e-5 && voice.knock < 1e-5 {
                    *slot = None;
                }
            }
        }
        self.eq.bass = 10f32.powf(db(p[BASS]) / 20.) - 1.;
        self.eq.treble = 10f32.powf(db(p[TREBLE]) / 20.) - 1.;
        for (x, amp) in mix.iter_mut().zip(&mut self.amp) {
            *x = amp.process(*x, &self.eq, p);
        }
        let mid = 0.5 * (mix[0] + mix[1]);
        let side = 0.5 * (mix[0] - mix[1]);
        let width = (2. * p[WIDTH] + self.wheel_now).min(2.);
        let pulse = self.phase.sin() * p[TREMOLO];
        self.phase += TAU * hz(p[SPEED]) / self.rate;
        if self.phase >= TAU {
            self.phase -= TAU;
        }
        let throw = mid * pulse * width.min(1.);
        let pan = side * width + throw;
        let centre = mid * (1. + pulse * (1. - width.min(1.)));
        let dry = [centre + pan, centre - pan];
        let [l, r] = &mut self.tank;
        let wet = [
            l.process(dry[0] + 0.12 * r.low),
            r.process(dry[1] - 0.12 * l.low),
        ];
        let wet_mid = (wet[0] + wet[1]) * 0.5;
        let gain = level(p[LEVEL]) * self.volume_now;
        let spring_gain = if self.hush == 0 {
            p[SPRING]
        } else {
            p[SPRING] * self.hush as f32 / self.hush_frames() as f32
        };
        let mut out: Pair = std::array::from_fn(|i| {
            let spring = wet_mid + width.min(1.) * (wet[i] - wet_mid);
            gain * (dry[i] * (1. - 0.35 * p[SPRING]) + spring_gain * spring)
        });
        if self.hush > 0 {
            self.hush -= 1;
            if self.hush == 0 {
                for tank in &mut self.tank {
                    tank.clear();
                }
                // The pickup and tone filters still hold a trace of the
                // silenced notes, which would ring the empty spring again.
                if self.voices.iter().all(Option::is_none) {
                    self.amp = Default::default();
                }
            }
        }
        // Leave ordinary strikes linear. Above the knee, apply the same
        // gain to both channels so dense sustained chords keep their image.
        let peak = out[0].abs().max(out[1].abs()) * super::NativeKind::Tines.output_trim();
        if peak > 0.8 {
            let gain = (0.8 + 0.19 * ((peak - 0.8) / 0.19).tanh()) / peak;
            out[0] *= gain;
            out[1] *= gain;
        }
        out
    }
}

impl super::NativeDevice for Tines {}

impl Instrument for Tines {
    // Automation may open the spring even if the preset starts dry.
    fn release_tail_frames(&self) -> u64 {
        (self.rate * TAIL_SECONDS) as u64
    }
    #[cfg(test)]
    fn effective_native_parameter(&self, param: usize) -> Option<f32> {
        self.feed.values.get(param).copied()
    }
    fn set_native_automation_frame(&mut self, values: &[Option<f32>]) {
        self.feed.set_overrides(values);
    }
    fn manual_native_parameter(&self, param: usize) -> Option<f32> {
        self.feed.manual_parameter(param)
    }
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right) {
            self.feed.tick(1);
            [*l, *r] = self.frame();
        }
    }
    fn note_on(&mut self, key: u8, velocity: u8) {
        if velocity == 0 {
            self.note_off(key);
            return;
        }
        if !(21..=108).contains(&key) {
            return;
        }
        self.feed.tick(64);
        for voice in self.voices.iter_mut().flatten().filter(|v| v.key == key) {
            voice.choke();
        }
        let slot = self
            .voices
            .iter()
            .position(Option::is_none)
            .unwrap_or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, slot)| {
                        let v = slot.as_ref().unwrap();
                        (v.down, (v.env * 10000.) as u32)
                    })
                    .unwrap()
                    .0
            });
        if let Some(old) = self.voices[slot] {
            for (r, last) in self.residual.iter_mut().zip(old.last) {
                *r += last;
            }
        }
        self.voices[slot] = Some(Voice::strike(key, velocity, &self.feed.values, self.rate));
    }
    fn note_off(&mut self, key: u8) {
        for voice in self.voices.iter_mut().flatten().filter(|v| v.key == key) {
            voice.lift();
        }
    }
    fn pitch_bend(&mut self, value: u16) {
        self.bend_wheel = (f64::from(value.min(16383)) - 8192.) / 8192.;
        self.retune();
    }
    fn control_change(&mut self, controller: u8, value: u8) {
        let v = f32::from(value.min(127)) / 127.;
        match controller {
            1 => self.wheel = v,
            // Data entry for RPN 0 sets the pitch-bend range.
            6 if self.rpn == (0, 0) => {
                self.bend_range = value.min(48);
                self.retune();
            }
            7 => self.volume = v * v,
            64 => self.pedal = value,
            98 | 99 => self.rpn = (127, 127),
            100 => self.rpn.1 = value,
            101 => self.rpn.0 = value,
            // On a silent instrument there is nothing to fade, and a fade
            // left pending would eat the next note's spring.
            120 if self.tail > 0 || self.voices.iter().any(Option::is_some) => {
                for voice in self.voices.iter_mut().flatten() {
                    voice.choke();
                }
                self.hush = self.hush_frames();
            }
            // Volume is a setting, not a gesture: MIDI RP-015 leaves it here.
            121 => {
                self.pedal = 0;
                self.wheel = 0.;
                self.rpn = (127, 127);
                self.bend_wheel = 0.;
                self.retune();
            }
            123 => self.all_notes_off(),
            _ => {}
        }
        // Nothing is sounding, so there is nothing to glide from.
        if self.tail == 0 && self.voices.iter().all(Option::is_none) {
            self.volume_now = self.volume;
            self.wheel_now = self.wheel;
        }
    }
    fn program_change(&mut self, program: u8) {
        if let Some(preset) = PRESETS.get(usize::from(program)) {
            self.feed.load_preset(preset);
        }
    }
    fn all_notes_off(&mut self) {
        self.pedal = 0;
        for voice in self.voices.iter_mut().flatten() {
            voice.lift();
        }
    }
    // Stop and Seek render nothing while stopped, and the engine declicks the
    // cut. Anything kept here would sound again at the next Play.
    fn reset_performance(&mut self) {
        self.clear();
        self.control_change(121, 0);
    }
    fn reset(&mut self) {
        self.volume = 1.;
        self.reset_performance();
    }
}
