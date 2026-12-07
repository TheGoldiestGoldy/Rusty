// SPDX-License-Identifier: GPL-3.0-or-later
//! Original synthesized drum voices for Rusty's DRUM RACK factory kits.
//!
//! Written for Rusty (GPL-3.0-or-later); no samples and no third-party code.
//! The classic analog recipes are textbook techniques: sine kicks with a
//! pitch sweep, tuned-body snares with filtered noise, six detuned square
//! oscillators through band-pass filters for metallic hats and cymbals, and
//! noise bursts for claps. Each kit is a [`DrumKitTone`] that colours every
//! voice, so one engine gives several distinct kits.
//!
//! Rendering allocates and runs off the audio thread; the rack plays the
//! resulting one-shots.

use core::f32::consts::TAU;

use crate::graph::StereoFrame;

/// One drum sound. The GM note in [`DrumVoice::gm_note`] is the default pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrumVoice {
    Kick,
    Rim,
    Snare,
    Clap,
    SnareB,
    LowTom,
    ClosedHat,
    MidTom,
    PedalHat,
    HighTom,
    OpenHat,
    Cowbell,
    Conga,
    Crash,
    Shaker,
    Ride,
}

impl DrumVoice {
    /// All voices in pad order, which is also GM order from note 36 to 51.
    pub const ALL: [Self; 16] = [
        Self::Kick,
        Self::Rim,
        Self::Snare,
        Self::Clap,
        Self::SnareB,
        Self::LowTom,
        Self::ClosedHat,
        Self::MidTom,
        Self::PedalHat,
        Self::HighTom,
        Self::OpenHat,
        Self::Cowbell,
        Self::Conga,
        Self::Crash,
        Self::Shaker,
        Self::Ride,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Kick => "Kick",
            Self::Rim => "Rim",
            Self::Snare => "Snare",
            Self::Clap => "Clap",
            Self::SnareB => "Snare B",
            Self::LowTom => "Low Tom",
            Self::ClosedHat => "Closed Hat",
            Self::MidTom => "Mid Tom",
            Self::PedalHat => "Pedal Hat",
            Self::HighTom => "High Tom",
            Self::OpenHat => "Open Hat",
            Self::Cowbell => "Cowbell",
            Self::Conga => "Conga",
            Self::Crash => "Crash",
            Self::Shaker => "Shaker",
            Self::Ride => "Ride",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|voice| voice.name() == name)
    }

    pub const fn gm_note(self) -> u8 {
        36 + self as u8
    }

    /// Hats share a choke group on a real kit: a closed or pedal hat stops a
    /// ringing open hat.
    pub const fn is_hat(self) -> bool {
        matches!(self, Self::ClosedHat | Self::PedalHat | Self::OpenHat)
    }
}

/// The character of a kit. Times are multipliers on each voice's natural
/// length; frequencies are multipliers on its natural pitch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrumKitTone {
    /// Kick fundamental in Hz.
    pub kick_hz: f32,
    /// Kick pitch-sweep depth (start frequency is `kick_hz * (1 + sweep)`).
    pub kick_sweep: f32,
    pub kick_decay: f32,
    /// Level of the transient click on the kick, 0..1.
    pub kick_click: f32,
    /// Snare body frequency in Hz.
    pub snare_hz: f32,
    /// Snare noise against body, 0..1.
    pub snare_noise: f32,
    pub snare_decay: f32,
    pub tom_tune: f32,
    pub tom_decay: f32,
    pub hat_decay: f32,
    /// Metallic oscillators (1) against plain noise (0) in hats and cymbals.
    pub metal: f32,
    /// Pitch multiplier on the metallic oscillator bank.
    pub metal_tune: f32,
    pub cymbal_decay: f32,
    pub clap_decay: f32,
    /// Soft-clip drive; 0 is clean.
    pub drive: f32,
    /// Bit depth for lo-fi crushing; 0 disables it.
    pub bits: f32,
    /// Sample-and-hold rate reduction factor; 1 disables it.
    pub downsample: f32,
    /// Output low-pass corner in Hz.
    pub lowpass_hz: f32,
    /// Ring-modulation mix at 1.1 kHz for industrial grit, 0..1.
    pub ring: f32,
}

impl DrumKitTone {
    /// Deep, round, long tails: the classic analog boom.
    pub const BOOM: Self = Self {
        kick_hz: 49.0,
        kick_sweep: 2.4,
        kick_decay: 1.6,
        kick_click: 0.15,
        snare_hz: 180.0,
        snare_noise: 0.55,
        snare_decay: 1.0,
        tom_tune: 0.9,
        tom_decay: 1.4,
        hat_decay: 1.0,
        metal: 1.0,
        metal_tune: 1.0,
        cymbal_decay: 1.0,
        clap_decay: 1.0,
        drive: 0.0,
        bits: 0.0,
        downsample: 1.0,
        lowpass_hz: 18_000.0,
        ring: 0.0,
    };

    /// Punchy, short kick with a click, bright noisy hats.
    pub const PUNCH: Self = Self {
        kick_hz: 54.0,
        kick_sweep: 4.0,
        kick_decay: 0.75,
        kick_click: 0.7,
        snare_hz: 205.0,
        snare_noise: 0.75,
        snare_decay: 0.9,
        tom_tune: 1.05,
        tom_decay: 0.9,
        hat_decay: 0.9,
        metal: 0.45,
        metal_tune: 1.1,
        cymbal_decay: 0.9,
        clap_decay: 1.1,
        drive: 0.35,
        bits: 0.0,
        downsample: 1.0,
        lowpass_hz: 18_000.0,
        ring: 0.0,
    };

    /// Short and dry for minimal and techno.
    pub const TIGHT: Self = Self {
        kick_hz: 58.0,
        kick_sweep: 3.0,
        kick_decay: 0.5,
        kick_click: 0.45,
        snare_hz: 220.0,
        snare_noise: 0.6,
        snare_decay: 0.55,
        tom_tune: 1.2,
        tom_decay: 0.6,
        hat_decay: 0.55,
        metal: 0.8,
        metal_tune: 1.2,
        cymbal_decay: 0.5,
        clap_decay: 0.6,
        drive: 0.15,
        bits: 0.0,
        downsample: 1.0,
        lowpass_hz: 16_000.0,
        ring: 0.0,
    };

    /// Crushed, dark and saturated, like a sampler from the dusty end.
    pub const DUST: Self = Self {
        kick_hz: 52.0,
        kick_sweep: 2.8,
        kick_decay: 0.9,
        kick_click: 0.3,
        snare_hz: 190.0,
        snare_noise: 0.65,
        snare_decay: 0.8,
        tom_tune: 0.95,
        tom_decay: 1.0,
        hat_decay: 0.8,
        metal: 0.6,
        metal_tune: 0.95,
        cymbal_decay: 0.7,
        clap_decay: 0.9,
        drive: 0.6,
        bits: 10.0,
        downsample: 2.5,
        lowpass_hz: 7_500.0,
        ring: 0.0,
    };

    /// Distorted, ringing and metallic.
    pub const STEEL: Self = Self {
        kick_hz: 47.0,
        kick_sweep: 5.0,
        kick_decay: 1.1,
        kick_click: 0.9,
        snare_hz: 240.0,
        snare_noise: 0.8,
        snare_decay: 1.1,
        tom_tune: 0.8,
        tom_decay: 1.2,
        hat_decay: 1.2,
        metal: 1.0,
        metal_tune: 1.35,
        cymbal_decay: 1.3,
        clap_decay: 1.3,
        drive: 1.0,
        bits: 0.0,
        downsample: 1.0,
        lowpass_hz: 14_000.0,
        ring: 0.35,
    };
}

/// Render one voice to a stereo one-shot at `sample_rate`.
pub fn render_drum_voice(
    voice: DrumVoice,
    tone: &DrumKitTone,
    sample_rate: u32,
) -> Vec<StereoFrame> {
    let rate = sample_rate.max(8_000) as f32;
    let mut ctx = Ctx {
        rate,
        noise: Noise(0x9E37_79B9 ^ (voice as u32).wrapping_mul(0x85EB_CA6B)),
    };
    let (mono, target, width) = match voice {
        DrumVoice::Kick => (kick(&mut ctx, tone), 0.95, 0.0),
        DrumVoice::Snare => (snare(&mut ctx, tone, 1.0, 1.0), 0.8, 0.1),
        DrumVoice::SnareB => (snare(&mut ctx, tone, 1.22, 0.65), 0.75, 0.1),
        DrumVoice::Rim => (rim(&mut ctx), 0.65, 0.0),
        DrumVoice::Clap => (clap(&mut ctx, tone), 0.75, 0.35),
        DrumVoice::LowTom => (tom(&mut ctx, tone, 82.0), 0.8, 0.0),
        DrumVoice::MidTom => (tom(&mut ctx, tone, 118.0), 0.8, 0.0),
        DrumVoice::HighTom => (tom(&mut ctx, tone, 165.0), 0.8, 0.0),
        DrumVoice::ClosedHat => (hat(&mut ctx, tone, 0.045), 0.55, 0.25),
        DrumVoice::PedalHat => (hat(&mut ctx, tone, 0.075), 0.45, 0.25),
        DrumVoice::OpenHat => (hat(&mut ctx, tone, 0.42), 0.55, 0.35),
        DrumVoice::Crash => (cymbal(&mut ctx, tone, 1.6, 4_500.0, 0.0), 0.6, 0.6),
        DrumVoice::Ride => (cymbal(&mut ctx, tone, 2.2, 3_200.0, 0.35), 0.5, 0.5),
        DrumVoice::Cowbell => (cowbell(&mut ctx), 0.6, 0.0),
        DrumVoice::Conga => (conga(&mut ctx, tone), 0.7, 0.0),
        DrumVoice::Shaker => (shaker(&mut ctx, tone), 0.45, 0.3),
    };
    let mono = colour(mono, tone, rate);
    stereo(normalize(mono, target), width, rate)
}

struct Ctx {
    rate: f32,
    noise: Noise,
}

impl Ctx {
    fn frames(&self, seconds: f32) -> usize {
        (seconds.max(0.005) * self.rate) as usize
    }
}

fn kick(ctx: &mut Ctx, tone: &DrumKitTone) -> Vec<f32> {
    let length = 0.55 * tone.kick_decay + 0.08;
    let decay = 6.5 / tone.kick_decay;
    let mut phase = 0.0_f32;
    let mut click = Biquad::highpass(2_500.0, 0.7, ctx.rate);
    (0..ctx.frames(length))
        .map(|i| {
            let t = i as f32 / ctx.rate;
            let freq = tone.kick_hz * (1.0 + tone.kick_sweep * (-t * 32.0).exp());
            phase = (phase + freq / ctx.rate).fract();
            // A short hold before the exponential fall keeps the body solid.
            let amp = if t < 0.012 {
                1.0
            } else {
                (-(t - 0.012) * decay).exp()
            };
            let body = (TAU * phase).sin() * amp;
            let snap = click.run(ctx.noise.next()) * (-t * 260.0).exp() * tone.kick_click;
            body + snap * 0.6
        })
        .collect()
}

fn snare(ctx: &mut Ctx, tone: &DrumKitTone, pitch: f32, length: f32) -> Vec<f32> {
    let decay = 0.22 * tone.snare_decay * length;
    let f1 = tone.snare_hz * pitch;
    let f2 = f1 * 1.83;
    let mut hp = Biquad::highpass(1_400.0, 0.7, ctx.rate);
    let mut bp = Biquad::bandpass(5_200.0, 0.6, ctx.rate);
    let (mut p1, mut p2) = (0.0_f32, 0.0_f32);
    (0..ctx.frames(decay * 2.5 + 0.05))
        .map(|i| {
            let t = i as f32 / ctx.rate;
            let drop = 1.0 + 0.25 * (-t * 60.0).exp();
            p1 = (p1 + f1 * drop / ctx.rate).fract();
            p2 = (p2 + f2 * drop / ctx.rate).fract();
            let body =
                ((TAU * p1).sin() * 0.65 + (TAU * p2).sin() * 0.35) * (-t / (decay * 0.45)).exp();
            let n = ctx.noise.next();
            let noise = (hp.run(n) * 0.7 + bp.run(n) * 0.5) * (-t / decay).exp();
            body * (1.0 - tone.snare_noise) + noise * tone.snare_noise * 1.4
        })
        .collect()
}

fn rim(ctx: &mut Ctx) -> Vec<f32> {
    let mut hp = Biquad::highpass(380.0, 0.7, ctx.rate);
    (0..ctx.frames(0.05))
        .map(|i| {
            let t = i as f32 / ctx.rate;
            let x = (TAU * 1_667.0 * t).sin() * 0.6 + (TAU * 455.0 * t).sin() * 0.5;
            (hp.run(x) * (-t * 140.0).exp() * 2.2).tanh()
        })
        .collect()
}

fn clap(ctx: &mut Ctx, tone: &DrumKitTone) -> Vec<f32> {
    let tail = 0.16 * tone.clap_decay;
    let mut bp = Biquad::bandpass(1_150.0, 1.2, ctx.rate);
    let mut hp = Biquad::highpass(700.0, 0.7, ctx.rate);
    (0..ctx.frames(0.035 + tail * 4.0))
        .map(|i| {
            let t = i as f32 / ctx.rate;
            let bursts: f32 = [0.0_f32, 0.009, 0.019, 0.028]
                .iter()
                .map(|start| {
                    if t >= *start {
                        (-(t - start) * 210.0).exp()
                    } else {
                        0.0
                    }
                })
                .sum();
            let tail_env = if t >= 0.028 {
                (-(t - 0.028) / tail).exp() * 0.55
            } else {
                0.0
            };
            hp.run(bp.run(ctx.noise.next())) * (bursts + tail_env) * 2.0
        })
        .collect()
}

fn tom(ctx: &mut Ctx, tone: &DrumKitTone, base_hz: f32) -> Vec<f32> {
    let freq = base_hz * tone.tom_tune;
    let decay = 0.28 * tone.tom_decay * (110.0 / base_hz).sqrt();
    let mut phase = 0.0_f32;
    let mut lp = Biquad::lowpass(3_000.0, 0.7, ctx.rate);
    (0..ctx.frames(decay * 4.0))
        .map(|i| {
            let t = i as f32 / ctx.rate;
            let f = freq * (1.0 + 0.45 * (-t * 22.0).exp());
            phase = (phase + f / ctx.rate).fract();
            let body = (TAU * phase).sin() * (-t / decay).exp();
            let stick = lp.run(ctx.noise.next()) * (-t * 120.0).exp() * 0.3;
            body + stick
        })
        .collect()
}

/// Six square oscillators at classic inharmonic ratios.
struct MetalBank {
    phases: [f32; 6],
    steps: [f32; 6],
}

impl MetalBank {
    fn new(tune: f32, rate: f32) -> Self {
        const HZ: [f32; 6] = [205.3, 304.4, 369.6, 522.7, 540.0, 800.0];
        Self {
            phases: [0.0, 0.13, 0.37, 0.61, 0.29, 0.83],
            steps: HZ.map(|hz| hz * tune / rate),
        }
    }

    fn next(&mut self) -> f32 {
        let mut sum = 0.0;
        for (phase, step) in self.phases.iter_mut().zip(self.steps) {
            *phase = (*phase + step).fract();
            sum += if *phase < 0.5 { 1.0 } else { -1.0 };
        }
        sum / 6.0
    }
}

fn hat(ctx: &mut Ctx, tone: &DrumKitTone, seconds: f32) -> Vec<f32> {
    let decay = seconds * tone.hat_decay;
    let mut metal = MetalBank::new(tone.metal_tune * 2.0, ctx.rate);
    let mut bp = Biquad::bandpass(10_000.0, 0.8, ctx.rate);
    let mut hp = Biquad::highpass(7_000.0, 0.7, ctx.rate);
    (0..ctx.frames(decay * 5.0 + 0.01))
        .map(|i| {
            let t = i as f32 / ctx.rate;
            let source = metal.next() * tone.metal + ctx.noise.next() * (1.0 - tone.metal);
            let env = (-t / decay).exp() * (1.0 - (-t * 3_000.0).exp());
            hp.run(bp.run(source)) * env * 1.6
        })
        .collect()
}

fn cymbal(ctx: &mut Ctx, tone: &DrumKitTone, seconds: f32, centre: f32, bell: f32) -> Vec<f32> {
    let decay = seconds * tone.cymbal_decay * 0.45;
    let mut metal = MetalBank::new(tone.metal_tune * 3.1, ctx.rate);
    let mut metal2 = MetalBank::new(tone.metal_tune * 4.37, ctx.rate);
    let mut bp = Biquad::bandpass(centre, 0.5, ctx.rate);
    let mut hp = Biquad::highpass(centre * 0.8, 0.7, ctx.rate);
    let bell_hz = [740.0 * tone.metal_tune, 1_110.0 * tone.metal_tune];
    (0..ctx.frames(decay * 4.0))
        .map(|i| {
            let t = i as f32 / ctx.rate;
            let wash = (metal.next() + metal2.next()) * 0.5 * tone.metal
                + ctx.noise.next() * (1.0 - tone.metal * 0.6);
            let shimmer = hp.run(bp.run(wash)) * (-t / decay).exp();
            let ping = (TAU * bell_hz[0] * t).sin() * 0.6 + (TAU * bell_hz[1] * t).sin() * 0.4;
            let attack = 1.0 - (-t * 1_500.0).exp();
            (shimmer * 1.5 + ping * bell * (-t / (decay * 0.6)).exp() * 0.5) * attack
        })
        .collect()
}

fn cowbell(ctx: &mut Ctx) -> Vec<f32> {
    let mut bp = Biquad::bandpass(800.0, 2.5, ctx.rate);
    let (mut a, mut b) = (0.0_f32, 0.0_f32);
    (0..ctx.frames(0.35))
        .map(|i| {
            let t = i as f32 / ctx.rate;
            a = (a + 540.0 / ctx.rate).fract();
            b = (b + 800.0 / ctx.rate).fract();
            let square = (if a < 0.5 { 1.0 } else { -1.0 }) + (if b < 0.5 { 1.0 } else { -1.0 });
            let env = 0.7 * (-t * 60.0).exp() + 0.3 * (-t * 9.0).exp();
            bp.run(square * 0.5) * env * 2.0
        })
        .collect()
}

fn conga(ctx: &mut Ctx, tone: &DrumKitTone) -> Vec<f32> {
    let freq = 330.0 * tone.tom_tune;
    let mut phase = 0.0_f32;
    (0..ctx.frames(0.3 * tone.tom_decay.sqrt()))
        .map(|i| {
            let t = i as f32 / ctx.rate;
            let f = freq * (1.0 + 0.12 * (-t * 40.0).exp());
            phase = (phase + f / ctx.rate).fract();
            (TAU * phase).sin() * (-t * 14.0 / tone.tom_decay.sqrt()).exp()
        })
        .collect()
}

fn shaker(ctx: &mut Ctx, tone: &DrumKitTone) -> Vec<f32> {
    let mut hp = Biquad::highpass(6_000.0, 0.7, ctx.rate);
    let decay = 0.06 * tone.hat_decay;
    (0..ctx.frames(0.012 + decay * 5.0))
        .map(|i| {
            let t = i as f32 / ctx.rate;
            let env = if t < 0.012 {
                t / 0.012
            } else {
                (-(t - 0.012) / decay).exp()
            };
            hp.run(ctx.noise.next()) * env
        })
        .collect()
}

/// Kit-wide colour: ring mod, drive, crushing and the output low-pass.
fn colour(mut mono: Vec<f32>, tone: &DrumKitTone, rate: f32) -> Vec<f32> {
    if tone.ring > 0.0 {
        for (i, sample) in mono.iter_mut().enumerate() {
            let carrier = (TAU * 1_100.0 * i as f32 / rate).sin();
            *sample = *sample * (1.0 - tone.ring) + *sample * carrier * tone.ring * 1.5;
        }
    }
    if tone.drive > 0.0 {
        let gain = 1.0 + tone.drive * 4.0;
        let norm = gain.tanh();
        for sample in &mut mono {
            *sample = (*sample * gain).tanh() / norm;
        }
    }
    if tone.downsample > 1.0 {
        let mut held = 0.0;
        let mut counter = 0.0_f32;
        for sample in &mut mono {
            counter -= 1.0;
            if counter <= 0.0 {
                held = *sample;
                counter += tone.downsample;
            }
            *sample = held;
        }
    }
    if tone.bits > 0.0 {
        let steps = 2.0_f32.powf(tone.bits - 1.0);
        for sample in &mut mono {
            *sample = (*sample * steps).round() / steps;
        }
    }
    if tone.lowpass_hz < rate * 0.45 {
        let mut lp = Biquad::lowpass(tone.lowpass_hz, 0.7, rate);
        for sample in &mut mono {
            *sample = lp.run(*sample);
        }
    }
    mono
}

fn normalize(mut mono: Vec<f32>, target: f32) -> Vec<f32> {
    let peak = mono.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
    if peak > 1.0e-6 {
        let gain = target / peak;
        for sample in &mut mono {
            *sample *= gain;
        }
    }
    // Short fade-out so no one-shot ends on a click.
    let fade = mono.len().min(64);
    let len = mono.len();
    for (index, sample) in mono[len - fade..].iter_mut().enumerate() {
        *sample *= 1.0 - (index + 1) as f32 / fade as f32;
    }
    mono
}

/// Widen by offsetting the right channel a little (Haas), keeping mono-safe
/// levels for the dry centre.
fn stereo(mono: Vec<f32>, width: f32, rate: f32) -> Vec<StereoFrame> {
    let offset = (width * 0.0007 * rate) as usize;
    (0..mono.len())
        .map(|i| {
            let dry = mono[i];
            let late = if i >= offset { mono[i - offset] } else { 0.0 };
            StereoFrame {
                left: dry,
                right: dry * (1.0 - width * 0.5) + late * width * 0.5,
            }
        })
        .collect()
}

/// Deterministic xorshift noise so every render of a kit is identical.
struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}

/// RBJ cookbook biquad, direct form I.
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Biquad {
    fn new(b: [f32; 3], a: [f32; 3]) -> Self {
        Self {
            b0: b[0] / a[0],
            b1: b[1] / a[0],
            b2: b[2] / a[0],
            a1: a[1] / a[0],
            a2: a[2] / a[0],
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    fn parts(hz: f32, q: f32, rate: f32) -> (f32, f32) {
        let w = TAU * hz.min(rate * 0.45) / rate;
        (w.cos(), w.sin() / (2.0 * q))
    }

    fn lowpass(hz: f32, q: f32, rate: f32) -> Self {
        let (cos, alpha) = Self::parts(hz, q, rate);
        Self::new(
            [(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        )
    }

    fn highpass(hz: f32, q: f32, rate: f32) -> Self {
        let (cos, alpha) = Self::parts(hz, q, rate);
        Self::new(
            [(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        )
    }

    fn bandpass(hz: f32, q: f32, rate: f32) -> Self {
        let (cos, alpha) = Self::parts(hz, q, rate);
        Self::new([alpha, 0.0, -alpha], [1.0 + alpha, -2.0 * cos, 1.0 - alpha])
    }

    fn run(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peak(frames: &[StereoFrame]) -> f32 {
        frames
            .iter()
            .fold(0.0_f32, |p, f| p.max(f.left.abs()).max(f.right.abs()))
    }

    #[test]
    fn every_voice_of_every_tone_is_finite_audible_and_bounded() {
        for tone in [
            DrumKitTone::BOOM,
            DrumKitTone::PUNCH,
            DrumKitTone::TIGHT,
            DrumKitTone::DUST,
            DrumKitTone::STEEL,
        ] {
            for voice in DrumVoice::ALL {
                let frames = render_drum_voice(voice, &tone, 48_000);
                assert!(!frames.is_empty(), "{voice:?}");
                assert!(frames.len() < 48_000 * 6, "{voice:?} too long");
                assert!(
                    frames
                        .iter()
                        .all(|f| f.left.is_finite() && f.right.is_finite())
                );
                let p = peak(&frames);
                assert!(p > 0.2 && p <= 1.0, "{voice:?} peak {p}");
                let last = frames.last().unwrap();
                assert!(last.left.abs() < 1.0e-3, "{voice:?} ends with a click");
            }
        }
    }

    #[test]
    fn voices_follow_the_gm_pad_order() {
        assert_eq!(DrumVoice::Kick.gm_note(), 36);
        assert_eq!(DrumVoice::Snare.gm_note(), 38);
        assert_eq!(DrumVoice::ClosedHat.gm_note(), 42);
        assert_eq!(DrumVoice::OpenHat.gm_note(), 46);
        assert_eq!(DrumVoice::Crash.gm_note(), 49);
        assert_eq!(DrumVoice::Ride.gm_note(), 51);
        for voice in DrumVoice::ALL {
            assert_eq!(DrumVoice::from_name(voice.name()), Some(voice));
        }
    }

    #[test]
    fn kick_carries_low_energy_and_hat_carries_high_energy() {
        // Zero-crossing rate is a cheap brightness proxy.
        let crossings = |frames: &[StereoFrame]| {
            frames
                .windows(2)
                .filter(|w| (w[0].left >= 0.0) != (w[1].left >= 0.0))
                .count() as f32
                / frames.len() as f32
        };
        let kick = render_drum_voice(DrumVoice::Kick, &DrumKitTone::BOOM, 48_000);
        let hat = render_drum_voice(DrumVoice::ClosedHat, &DrumKitTone::BOOM, 48_000);
        assert!(crossings(&kick) < 0.01);
        assert!(crossings(&hat) > 0.1);
    }
}
