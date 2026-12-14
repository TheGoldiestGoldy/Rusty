// SPDX-License-Identifier: GPL-3.0-or-later
//! Signals and measurements shared by the 370 kernel tests. Test-only.

use super::Frame;

/// Every rate the driver accepts (`driver.rs`: 44100, 48000, 88200, 96000).
pub const RATES: [u32; 4] = [44_100, 48_000, 88_200, 96_000];

/// Block sizes exercised by the block-split tests, including odd tails.
pub const BLOCKS: [usize; 5] = [1, 64, 128, 333, 512];

pub fn sine(freq: f32, rate: u32, i: usize, amp: f32) -> f32 {
    let phase = std::f64::consts::TAU * f64::from(freq) * i as f64 / f64::from(rate);
    (phase.sin() as f32) * amp
}

pub fn mono(x: f32) -> Frame {
    [x, x]
}

/// Deterministic xorshift32 noise in [-1, 1).
pub struct Noise(u32);

impl Noise {
    pub fn new(seed: u32) -> Self {
        Self(seed.max(1))
    }

    pub fn next(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}

pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
    (sum / samples.len() as f64).sqrt() as f32
}

pub fn db(x: f32) -> f32 {
    20.0 * x.max(1e-12).log10()
}

/// Amplitude of the `freq` component of `samples` (single-bin DFT with a
/// Hann window, normalised so a full-scale sine reads 1.0).
pub fn tone_amplitude(samples: &[f32], freq: f32, rate: u32) -> f32 {
    let n = samples.len();
    let (mut re, mut im, mut window_sum) = (0.0_f64, 0.0_f64, 0.0_f64);
    for (i, &x) in samples.iter().enumerate() {
        let w = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
        let phase = std::f64::consts::TAU * f64::from(freq) * i as f64 / f64::from(rate);
        re += f64::from(x) * w * phase.cos();
        im += f64::from(x) * w * phase.sin();
        window_sum += w;
    }
    (2.0 * (re * re + im * im).sqrt() / window_sum) as f32
}

pub fn max_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

pub fn all_finite(frames: &[Frame]) -> bool {
    frames.iter().all(|f| f[0].is_finite() && f[1].is_finite())
}

/// Test-side stand-in for the engine's `Linear` glide: steps a control
/// toward a target over `frames`, as `AutomatedLinear` will after
/// integration.
pub struct Glide {
    value: f32,
    step: f32,
    left: u32,
}

impl Glide {
    pub fn new(value: f32) -> Self {
        Self {
            value,
            step: 0.0,
            left: 0,
        }
    }

    pub fn to(&mut self, target: f32, frames: u32) {
        self.left = frames.max(1);
        self.step = (target - self.value) / self.left as f32;
    }

    pub fn next(&mut self) -> f32 {
        if self.left > 0 {
            self.left -= 1;
            self.value += self.step;
        }
        self.value
    }
}
