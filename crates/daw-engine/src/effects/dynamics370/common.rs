// SPDX-License-Identifier: GPL-3.0-or-later
//! Primitives shared by the 370 kernels. Formulas mirror the engine's
//! existing COMP (`Compressor::coefficient`, `compressor_reduction_db`) and
//! KEY (`KeyPath`) so integration can later point both at one definition.

/// One stereo frame, `[left, right]`.
pub type Frame = [f32; 2];

/// Linear level treated as silence by every detector (-120 dBFS).
pub const LEVEL_FLOOR: f32 = 1e-6;
/// dB reported for a level at or below [`LEVEL_FLOOR`].
pub const FLOOR_DB: f32 = -120.0;
/// Soft-knee width shared with COMP's `compressor_reduction_db`.
pub const KNEE_DB: f32 = 6.0;
/// Peak hold of the self-key detector: COMP's `KEY_HOLD_MS`.
pub const KEY_HOLD_MS: f32 = 15.0;
/// Fall time constant after the hold: COMP's `KEY_FALL_MS`.
pub const KEY_FALL_MS: f32 = 30.0;
/// While a frequency moves, filter coefficients update at most this often
/// (the engine's `COEFF_INTERVAL`).
pub const COEFF_INTERVAL: u32 = 32;
/// Highest crossover as a fraction of the sample rate.
pub const MAX_CROSSOVER_FRACTION: f32 = 0.4;

/// `value` if finite, else `fallback` (the engine's `finite_or`).
#[inline]
pub fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

/// Stereo-linked detector input: the louder channel's magnitude.
/// Non-finite samples read as silence so one bad sample cannot latch a
/// detector.
#[inline]
pub fn linked_peak(frame: Frame) -> f32 {
    let level = frame[0].abs().max(frame[1].abs());
    if level.is_finite() { level } else { 0.0 }
}

/// Level in dBFS with the shared floor.
#[inline]
pub fn level_db(level: f32) -> f32 {
    if level > LEVEL_FLOOR {
        20.0 * level.log10()
    } else {
        FLOOR_DB
    }
}

#[inline]
pub fn db_to_amp(db: f32) -> f32 {
    10_f32.powf(db / 20.0)
}

/// One-pole coefficient for a time constant in ms: a step reaches
/// `1 - 1/e` after `ms`. Identical to `Compressor::coefficient`.
#[inline]
pub fn coefficient(ms: f32, rate: u32) -> f32 {
    (-1.0 / (ms * 0.001 * rate.max(1) as f32))
        .exp()
        .clamp(0.0, 0.999_999)
}

/// Whole frames in `ms` at `rate`, rounded.
#[inline]
pub fn frames_for_ms(ms: f32, rate: u32) -> u32 {
    (ms.max(0.0) * 0.001 * rate.max(1) as f32).round() as u32
}

/// Quadratic soft knee of width `knee` centred on `over = 0`: 0 below the
/// knee, `slope * over` above it. With `slope = 1 - 1/ratio` and a 6 dB
/// knee this is exactly COMP's `compressor_reduction_db`.
#[inline]
pub fn knee(over: f32, slope: f32, knee: f32) -> f32 {
    let half = knee * 0.5;
    if over <= -half {
        0.0
    } else if over >= half {
        over * slope
    } else {
        let x = over + half;
        slope * x * x / (2.0 * knee)
    }
}

/// One-pole coefficient cached by its time constant, so `exp` only runs
/// when the control actually moves (COMP's `attack_last` pattern).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ballistic {
    ms: f32,
    coeff: f32,
}

impl Ballistic {
    pub fn new(ms: f32, rate: u32) -> Self {
        Self {
            ms,
            coeff: coefficient(ms, rate),
        }
    }

    #[inline]
    pub fn get(&mut self, ms: f32, rate: u32) -> f32 {
        if ms != self.ms {
            self.ms = ms;
            self.coeff = coefficient(ms, rate);
        }
        self.coeff
    }
}

/// Peak hold with an exponential fall: COMP's key detector without the
/// key gain and HPF (those stay in `KeyPath`). Rises instantly, holds
/// [`KEY_HOLD_MS`], then falls with a [`KEY_FALL_MS`] time constant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PeakHold {
    hold_frames: u32,
    hold_left: u32,
    fall: f32,
    held: f32,
}

impl PeakHold {
    pub fn new(rate: u32) -> Self {
        Self {
            hold_frames: frames_for_ms(KEY_HOLD_MS, rate),
            hold_left: 0,
            fall: coefficient(KEY_FALL_MS, rate),
            held: 0.0,
        }
    }

    #[inline]
    pub fn next(&mut self, level: f32) -> f32 {
        let level = if level.is_finite() { level } else { 0.0 };
        if level >= self.held {
            self.held = level;
            self.hold_left = self.hold_frames;
        } else if self.hold_left > 0 {
            self.hold_left -= 1;
        } else {
            self.held = level + (self.held - level) * self.fall;
            if self.held < 1e-9 {
                self.held = 0.0;
            }
        }
        self.held
    }

    pub fn reset(&mut self) {
        self.hold_left = 0;
        self.held = 0.0;
    }
}

/// Second-order section in transposed direct form II with `f64`
/// coefficients and state for two channels. Same structure and denormal
/// rule as the engine's `Biquad`; `f64` keeps the LR4 identities exact to
/// well under 0.001 dB at 40 Hz / 96 kHz.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Section {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: [f64; 2],
    z2: [f64; 2],
    /// Last two inputs and outputs per channel. TDF-II memory depends on
    /// the coefficients; on a retune it is re-derived from this history so
    /// the new filter continues from the signal, not from a state the old
    /// coefficients built.
    x: [[f64; 2]; 2],
    y: [[f64; 2]; 2],
}

/// Butterworth Q of each LR4 section.
const BUTTERWORTH_Q: f64 = std::f64::consts::FRAC_1_SQRT_2;

#[derive(Clone, Copy, Debug)]
pub enum Shape {
    Lowpass,
    Highpass,
    Allpass,
}

/// Clamp a crossover frequency to a stable digital range.
#[inline]
pub fn safe_frequency(freq: f32, rate: u32) -> f32 {
    let top = rate.max(1) as f32 * MAX_CROSSOVER_FRACTION;
    finite_or(freq, 1000.0).clamp(10.0, top)
}

impl Section {
    pub fn new(shape: Shape, freq: f32, rate: u32) -> Self {
        let mut section = Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: [0.0; 2],
            z2: [0.0; 2],
            x: [[0.0; 2]; 2],
            y: [[0.0; 2]; 2],
        };
        section.set(shape, freq, rate);
        section
    }

    /// RBJ coefficients for `shape` at `freq` (Butterworth Q). All three
    /// shapes share one denominator, which is what makes
    /// `LP² + HP² = AP` hold digitally. Filter memory is kept.
    pub fn set(&mut self, shape: Shape, freq: f32, rate: u32) {
        let freq = f64::from(safe_frequency(freq, rate));
        let w = std::f64::consts::TAU * freq / f64::from(rate.max(1));
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * BUTTERWORTH_Q);
        let a0 = 1.0 + alpha;
        let (b0, b1, b2) = match shape {
            Shape::Lowpass => ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0),
            Shape::Highpass => ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0),
            Shape::Allpass => (1.0 - alpha, -2.0 * cos, 1.0 + alpha),
        };
        let coefficients = [
            b0 / a0,
            b1 / a0,
            b2 / a0,
            -2.0 * cos / a0,
            (1.0 - alpha) / a0,
        ];
        if coefficients == [self.b0, self.b1, self.b2, self.a1, self.a2] {
            return;
        }
        [self.b0, self.b1, self.b2, self.a1, self.a2] = coefficients;
        for channel in 0..2 {
            let [x1, x2] = self.x[channel];
            let [y1, y2] = self.y[channel];
            self.z1[channel] = self.b1 * x1 - self.a1 * y1 + self.b2 * x2 - self.a2 * y2;
            self.z2[channel] = self.b2 * x1 - self.a2 * y1;
        }
    }

    #[inline]
    pub fn run(&mut self, input: f64, channel: usize) -> f64 {
        let output = self.b0 * input + self.z1[channel];
        let z1 = self.b1 * input - self.a1 * output + self.z2[channel];
        let z2 = self.b2 * input - self.a2 * output;
        if z1.is_finite() && z2.is_finite() {
            self.z1[channel] = if z1.abs() < 1e-20 { 0.0 } else { z1 };
            self.z2[channel] = if z2.abs() < 1e-20 { 0.0 } else { z2 };
            self.x[channel] = [input, self.x[channel][0]];
            self.y[channel] = [output, self.y[channel][0]];
        } else {
            // A non-finite input poisons TDF-II memory forever; drop it so
            // the next finite sample is processed normally.
            self.z1[channel] = 0.0;
            self.z2[channel] = 0.0;
            self.x[channel] = [0.0; 2];
            self.y[channel] = [0.0; 2];
        }
        output
    }

    pub fn reset(&mut self) {
        self.z1 = [0.0; 2];
        self.z2 = [0.0; 2];
        self.x = [[0.0; 2]; 2];
        self.y = [[0.0; 2]; 2];
    }
}

/// Linkwitz-Riley 4th-order crossover: two cascaded Butterworth low-pass
/// sections and two cascaded high-pass sections at one frequency.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lr4 {
    lp: [Section; 2],
    hp: [Section; 2],
    freq: f32,
}

impl Lr4 {
    pub fn new(freq: f32, rate: u32) -> Self {
        Self {
            lp: [Section::new(Shape::Lowpass, freq, rate); 2],
            hp: [Section::new(Shape::Highpass, freq, rate); 2],
            freq,
        }
    }

    pub fn freq(&self) -> f32 {
        self.freq
    }

    /// New coefficients, memory kept.
    pub fn set(&mut self, freq: f32, rate: u32) {
        self.freq = freq;
        for section in &mut self.lp {
            section.set(Shape::Lowpass, freq, rate);
        }
        for section in &mut self.hp {
            section.set(Shape::Highpass, freq, rate);
        }
    }

    /// `(low, high)` for one channel sample.
    #[inline]
    pub fn split(&mut self, input: f64, channel: usize) -> (f64, f64) {
        let low = self.lp[0].run(input, channel);
        let low = self.lp[1].run(low, channel);
        let high = self.hp[0].run(input, channel);
        let high = self.hp[1].run(high, channel);
        (low, high)
    }

    pub fn reset(&mut self) {
        for section in self.lp.iter_mut().chain(self.hp.iter_mut()) {
            section.reset();
        }
    }
}

/// Linear per-sample ramp toward a target over a fixed number of frames.
/// Kernel-internal state for values derived from several stepped controls
/// (MULTIBAND solo); ordinary knobs are smoothed by the engine.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ramp {
    value: f32,
    target: f32,
    step: f32,
    left: u32,
}

impl Ramp {
    pub fn new(value: f32) -> Self {
        Self {
            value,
            target: value,
            step: 0.0,
            left: 0,
        }
    }

    #[inline]
    pub fn set_target(&mut self, target: f32, frames: u32) {
        if target == self.target {
            return;
        }
        self.target = target;
        if frames == 0 {
            self.value = target;
            self.left = 0;
        } else {
            self.left = frames;
            self.step = (target - self.value) / frames as f32;
        }
    }

    /// Last value returned by [`Self::tick`].
    #[inline]
    pub fn value(&self) -> f32 {
        self.value
    }

    #[inline]
    pub fn tick(&mut self) -> f32 {
        if self.left > 0 {
            self.left -= 1;
            self.value = if self.left == 0 {
                self.target
            } else {
                self.value + self.step
            };
        }
        self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knee_matches_the_existing_compressor_curve() {
        // Re-derived from `compressor_reduction_db` at the base commit:
        // 6 dB knee, slope 1 - 1/ratio.
        let comp = |input: f32, threshold: f32, ratio: f32| {
            let slope = 1.0 - 1.0 / ratio.max(1.0);
            let over = input - threshold;
            if over <= -3.0 {
                0.0
            } else if over >= 3.0 {
                over * slope
            } else {
                let x = over + 3.0;
                slope * x * x / 12.0
            }
        };
        for ratio in [1.0, 2.0, 4.0, 10.0, 20.0] {
            for step in 0..=120 {
                let input = -60.0 + step as f32 * 0.5;
                let ours = knee(input + 18.0, 1.0 - 1.0 / ratio, KNEE_DB);
                assert_eq!(ours, comp(input, -18.0, ratio), "{input} {ratio}");
            }
        }
        // Continuity at both knee edges for a negative (expanding) slope.
        let s = -0.5;
        assert!((knee(3.0, s, 6.0) - knee(3.0 - 1e-4, s, 6.0)).abs() < 1e-3);
        assert!(knee(-3.0 + 1e-4, s, 6.0).abs() < 1e-6);
    }

    #[test]
    fn ballistic_reaches_63_percent_after_its_time_constant() {
        for rate in [44_100, 48_000, 88_200, 96_000] {
            for ms in [0.5_f32, 10.0, 120.0] {
                let c = coefficient(ms, rate);
                let mut y = 0.0_f32;
                let n = (ms * 0.001 * rate as f32).round() as usize;
                for _ in 0..n {
                    y = 1.0 + (y - 1.0) * c;
                }
                let target = 1.0 - (-1.0_f32).exp();
                assert!((y - target).abs() < 0.01, "{rate} {ms} {y}");
            }
        }
    }

    #[test]
    fn peak_hold_holds_then_falls_with_the_key_constants() {
        let rate = 48_000;
        let mut hold = PeakHold::new(rate);
        assert_eq!(hold.next(0.5), 0.5);
        let hold_frames = frames_for_ms(KEY_HOLD_MS, rate);
        for _ in 0..hold_frames {
            assert_eq!(hold.next(0.0), 0.5);
        }
        let fall = frames_for_ms(KEY_FALL_MS, rate);
        let mut value = 0.0;
        for _ in 0..fall {
            value = hold.next(0.0);
        }
        assert!((value - 0.5 * (-1.0_f32).exp()).abs() < 0.005, "{value}");
        assert_eq!(hold.next(f32::NAN), hold.held);
    }

    #[test]
    fn a_poisoned_section_recovers_on_the_next_finite_sample() {
        let mut section = Section::new(Shape::Lowpass, 1000.0, 48_000);
        let _ = section.run(f64::NAN, 0);
        assert!(section.run(0.25, 0).is_finite());
        assert!(section.run(0.25, 1).is_finite());
    }
}
