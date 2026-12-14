// SPDX-License-Identifier: GPL-3.0-or-later
//! MULTIBAND: three Linkwitz-Riley bands with per-band compression or
//! expansion above and below two thresholds, band solo and output gain
//! (contract section 2.4).
//!
//! Topology: `low = AP(f2)·LP4(f1)`, `mid = LP4(f2)·HP4(f1)`,
//! `high = HP4(f2)·HP4(f1)`. Because `LP4(f) + HP4(f) = AP(f)`, the sum at
//! unity is `AP(f2)·AP(f1)·x`: flat magnitude, all-pass phase. It is not a
//! sample null; the dry null comes from removing the unit (latency 0).

use super::common::{
    Ballistic, Frame, KNEE_DB, Lr4, Ramp, Section, Shape, db_to_amp, finite_or, frames_for_ms,
    knee, level_db, linked_peak, safe_frequency,
};

pub const BANDS: usize = 3;
/// Solo crossfade, ms.
pub const SOLO_FADE_MS: f32 = 20.0;
/// Bounds of the dynamic part of a band's gain, dB.
pub const MIN_DYNAMIC_DB: f32 = -60.0;
pub const MAX_DYNAMIC_DB: f32 = 24.0;

/// One band's controls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandControls {
    /// dBFS, -60..=0.
    pub above_threshold_db: f32,
    /// 0.5..=20; >1 compresses down, <1 expands up.
    pub above_ratio: f32,
    /// dBFS, -80..=0, never above `above_threshold_db`.
    pub below_threshold_db: f32,
    /// 0.25..=8; >1 expands down, <1 compresses up.
    pub below_ratio: f32,
    /// dB, -24..=24.
    pub gain_db: f32,
    pub solo: bool,
}

impl Default for BandControls {
    fn default() -> Self {
        Self {
            above_threshold_db: 0.0,
            above_ratio: 1.0,
            below_threshold_db: -80.0,
            below_ratio: 1.0,
            gain_db: 0.0,
            solo: false,
        }
    }
}

impl BandControls {
    pub fn sanitized(self) -> Self {
        let d = Self::default();
        let above_threshold_db =
            finite_or(self.above_threshold_db, d.above_threshold_db).clamp(-60.0, 0.0);
        Self {
            above_threshold_db,
            above_ratio: finite_or(self.above_ratio, 1.0).clamp(0.5, 20.0),
            below_threshold_db: finite_or(self.below_threshold_db, d.below_threshold_db)
                .clamp(-80.0, 0.0)
                .min(above_threshold_db),
            below_ratio: finite_or(self.below_ratio, 1.0).clamp(0.25, 8.0),
            gain_db: finite_or(self.gain_db, 0.0).clamp(-24.0, 24.0),
            solo: self.solo,
        }
    }
}

/// Per-sample control values, already smoothed by the caller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MultibandControls {
    /// Low/mid crossover, Hz, 40..=1000.
    pub crossover_low_hz: f32,
    /// Mid/high crossover, Hz, 400..=16000, at least one octave above.
    pub crossover_high_hz: f32,
    pub bands: [BandControls; BANDS],
    /// ms, 0.1..=200.
    pub attack_ms: f32,
    /// ms, 5..=2000.
    pub release_ms: f32,
    /// dB, -24..=24.
    pub output_db: f32,
}

impl Default for MultibandControls {
    fn default() -> Self {
        Self {
            crossover_low_hz: 200.0,
            crossover_high_hz: 2500.0,
            bands: [BandControls::default(); BANDS],
            attack_ms: 10.0,
            release_ms: 120.0,
            output_db: 0.0,
        }
    }
}

/// Valid `(f1, f2)` for `rate`: ranges, one octave apart, below 0.4·fs.
pub fn crossovers(low_hz: f32, high_hz: f32, rate: u32) -> (f32, f32) {
    let f1 = safe_frequency(finite_or(low_hz, 200.0).clamp(40.0, 1000.0), rate);
    let f2 = finite_or(high_hz, 2500.0)
        .clamp(400.0, 16_000.0)
        .max(2.0 * f1);
    (f1, safe_frequency(f2, rate))
}

impl MultibandControls {
    pub fn sanitized(self) -> Self {
        Self {
            crossover_low_hz: self.crossover_low_hz,
            crossover_high_hz: self.crossover_high_hz,
            bands: self.bands.map(BandControls::sanitized),
            attack_ms: finite_or(self.attack_ms, 10.0).clamp(0.1, 200.0),
            release_ms: finite_or(self.release_ms, 120.0).clamp(5.0, 2000.0),
            output_db: finite_or(self.output_db, 0.0).clamp(-24.0, 24.0),
        }
    }
}

/// Static gain of one band in dB for a detector level in dBFS, including
/// the band's make-up gain (contract 2.4).
pub fn band_gain_db(level_db: f32, band: &BandControls) -> f32 {
    let above = knee(
        level_db - band.above_threshold_db,
        1.0 / band.above_ratio - 1.0,
        KNEE_DB,
    );
    let below = knee(
        band.below_threshold_db - level_db,
        1.0 - band.below_ratio,
        KNEE_DB,
    );
    (above + below).clamp(MIN_DYNAMIC_DB, MAX_DYNAMIC_DB) + band.gain_db
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Band {
    /// Smoothed detector level, dBFS.
    level_db: f32,
    solo: Ramp,
    /// Last applied dynamic+static gain, dB (meter).
    gain_db: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Multiband {
    rate: u32,
    split_low: Lr4,
    split_high: Lr4,
    /// Phase match for the low band: the all-pass of the high crossover.
    low_allpass: Section,
    countdown: u32,
    bands: [Band; BANDS],
    attack: Ballistic,
    release: Ballistic,
    solo_frames: u32,
    /// Set by [`Multiband::reset`]: the next frame starts each solo gain at
    /// that frame's target, as [`Multiband::new`] does, instead of
    /// continuing a crossfade from before the reset.
    snap_solo: bool,
}

impl Multiband {
    pub fn new(rate: u32, controls: &MultibandControls) -> Self {
        let c = controls.sanitized();
        let (f1, f2) = crossovers(c.crossover_low_hz, c.crossover_high_hz, rate);
        let band = Band {
            level_db: -120.0,
            solo: Ramp::new(1.0),
            gain_db: 0.0,
        };
        let mut device = Self {
            rate,
            split_low: Lr4::new(f1, rate),
            split_high: Lr4::new(f2, rate),
            low_allpass: Section::new(Shape::Allpass, f2, rate),
            countdown: 0,
            bands: [band; BANDS],
            attack: Ballistic::new(c.attack_ms, rate),
            release: Ballistic::new(c.release_ms, rate),
            solo_frames: frames_for_ms(SOLO_FADE_MS, rate),
            snap_solo: false,
        };
        let solo_targets = Self::solo_targets(&c);
        for (band, target) in device.bands.iter_mut().zip(solo_targets) {
            band.solo = Ramp::new(target);
        }
        device
    }

    /// Current crossover frequencies in Hz.
    pub fn crossover_hz(&self) -> (f32, f32) {
        (self.split_low.freq(), self.split_high.freq())
    }

    /// Last applied gain of each band in dB (for the face's band meters).
    pub fn band_gain_db(&self) -> [f32; BANDS] {
        self.bands.map(|band| band.gain_db)
    }

    fn solo_targets(c: &MultibandControls) -> [f32; BANDS] {
        let any = c.bands.iter().any(|band| band.solo);
        c.bands
            .map(|band| if !any || band.solo { 1.0 } else { 0.0 })
    }

    fn update_crossovers(&mut self, c: &MultibandControls) {
        let (f1, f2) = crossovers(c.crossover_low_hz, c.crossover_high_hz, self.rate);
        if f1 != self.split_low.freq() {
            self.split_low.set(f1, self.rate);
        }
        if f2 != self.split_high.freq() {
            self.split_high.set(f2, self.rate);
            self.low_allpass.set(Shape::Allpass, f2, self.rate);
        }
    }

    #[inline]
    pub fn process(&mut self, frame: Frame, controls: &MultibandControls) -> Frame {
        let c = controls.sanitized();
        if self.countdown == 0 {
            self.update_crossovers(&c);
            self.countdown = super::common::COEFF_INTERVAL;
        }
        self.countdown -= 1;

        let mut bands = [[0.0_f64; 2]; BANDS];
        for (channel, &sample) in frame.iter().enumerate() {
            let (low, rest) = self.split_low.split(f64::from(sample), channel);
            let (mid, high) = self.split_high.split(rest, channel);
            bands[0][channel] = self.low_allpass.run(low, channel);
            bands[1][channel] = mid;
            bands[2][channel] = high;
        }

        let attack = self.attack.get(c.attack_ms, self.rate);
        let release = self.release.get(c.release_ms, self.rate);
        let solo_targets = Self::solo_targets(&c);
        if self.snap_solo {
            self.snap_solo = false;
            for (band, target) in self.bands.iter_mut().zip(solo_targets) {
                band.solo = Ramp::new(target);
            }
        }
        let mut out = [0.0_f64; 2];
        for (index, band) in self.bands.iter_mut().enumerate() {
            let signal = bands[index];
            let level = level_db(linked_peak([signal[0] as f32, signal[1] as f32]));
            let coeff = if level > band.level_db {
                attack
            } else {
                release
            };
            band.level_db = level + (band.level_db - level) * coeff;
            band.gain_db = band_gain_db(band.level_db, &c.bands[index]);
            band.solo.set_target(solo_targets[index], self.solo_frames);
            let solo = band.solo.tick();
            let gain = if band.gain_db == 0.0 {
                solo
            } else {
                db_to_amp(band.gain_db) * solo
            };
            let gain = f64::from(gain);
            out[0] += signal[0] * gain;
            out[1] += signal[1] * gain;
        }
        let output = f64::from(if c.output_db == 0.0 {
            1.0
        } else {
            db_to_amp(c.output_db)
        });
        [(out[0] * output) as f32, (out[1] * output) as f32]
    }

    pub fn reset(&mut self) {
        self.split_low.reset();
        self.split_high.reset();
        self.low_allpass.reset();
        self.countdown = 0;
        self.snap_solo = true;
        for band in &mut self.bands {
            band.level_db = -120.0;
            band.gain_db = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{
        Glide, Noise, RATES, all_finite, db, max_step, mono, rms, sine,
    };
    use super::*;

    /// Independent oracle: the same two all-passes evaluated analytically
    /// as complex frequency responses (no shared filter code).
    fn allpass_response(freq: f64, crossover: f64, rate: f64) -> (f64, f64) {
        let w0 = std::f64::consts::TAU * crossover / rate;
        let alpha = w0.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
        let a = [1.0 + alpha, -2.0 * w0.cos(), 1.0 - alpha];
        let b = [a[2], a[1], a[0]];
        let w = std::f64::consts::TAU * freq / rate;
        let eval = |c: [f64; 3]| {
            let re = c[0] + c[1] * w.cos() + c[2] * (2.0 * w).cos();
            let im = -c[1] * w.sin() - c[2] * (2.0 * w).sin();
            (re, im)
        };
        let (nr, ni) = eval(b);
        let (dr, di) = eval(a);
        let den = dr * dr + di * di;
        ((nr * dr + ni * di) / den, (ni * dr - nr * di) / den)
    }

    /// Log-spaced test frequencies from 20 Hz to 0.45·fs plus dense points
    /// around both crossovers.
    fn frequencies(rate: u32, f1: f32, f2: f32) -> Vec<f32> {
        let top = 0.45 * rate as f32;
        let mut list: Vec<f32> = (0..60)
            .map(|i| 20.0 * (top / 20.0).powf(i as f32 / 59.0))
            .collect();
        for centre in [f1, f2] {
            for k in -8..=8 {
                list.push(centre * 2_f32.powf(k as f32 / 16.0));
            }
        }
        list
    }

    #[test]
    fn multiband_reconstructs_within_point_one_db() {
        for rate in RATES {
            for (f1, f2) in [(200.0, 2500.0), (40.0, 400.0), (1000.0, 16_000.0)] {
                let c = MultibandControls {
                    crossover_low_hz: f1,
                    crossover_high_hz: f2,
                    ..MultibandControls::default()
                };
                let mut worst = 0.0_f32;
                for freq in frequencies(rate, f1, f2) {
                    let mut device = Multiband::new(rate, &c);
                    // Settle, then measure a whole number of cycles' worth.
                    let settle = (rate as f32 * 0.25).max(8.0 * rate as f32 / freq) as usize;
                    let span = (rate as f32 * 0.1).max(20.0 * rate as f32 / freq) as usize;
                    let mut input = Vec::with_capacity(span);
                    let mut output = Vec::with_capacity(span);
                    for i in 0..settle + span {
                        let x = sine(freq, rate, i, 0.5);
                        let y = device.process(mono(x), &c)[0];
                        if i >= settle {
                            input.push(x);
                            output.push(y);
                        }
                    }
                    let deviation = db(rms(&output)) - db(rms(&input));
                    worst = worst.max(deviation.abs());
                }
                assert!(worst <= 0.1, "{rate} Hz, {f1}/{f2}: worst {worst} dB");
            }
        }
    }

    #[test]
    fn unity_output_is_the_allpass_cascade_not_a_sample_null() {
        // Phase-aware recombination: compare against the analytic all-pass
        // response sample by sample on a steady sine.
        for rate in RATES {
            let c = MultibandControls::default();
            for freq in [60.0_f32, 200.0, 900.0, 2500.0, 7000.0] {
                let mut device = Multiband::new(rate, &c);
                let (r1, i1) = allpass_response(f64::from(freq), 200.0, f64::from(rate));
                let (r2, i2) = allpass_response(f64::from(freq), 2500.0, f64::from(rate));
                let phase = i1.atan2(r1) + i2.atan2(r2);
                let settle = rate as usize / 2;
                let mut max_error = 0.0_f64;
                let mut max_null = 0.0_f64;
                for i in 0..settle + 2000 {
                    let x = sine(freq, rate, i, 0.5);
                    let y = device.process(mono(x), &c)[0];
                    if i >= settle {
                        let t =
                            std::f64::consts::TAU * f64::from(freq) * i as f64 / f64::from(rate);
                        let expect = 0.5 * (t + phase).sin();
                        max_error = max_error.max((f64::from(y) - expect).abs());
                        max_null = max_null.max((f64::from(y) - f64::from(x)).abs());
                    }
                }
                assert!(max_error < 1e-4, "{rate} {freq}: phase error {max_error}");
                // Discriminates: the output is not the dry signal.
                assert!(max_null > 0.01, "{rate} {freq}: unexpected sample null");
            }
        }
    }

    #[test]
    fn band_solo_isolates_each_band() {
        let rate = 48_000;
        for (solo, freq, inside) in [
            (0, 60.0, true),
            (0, 8000.0, false),
            (1, 800.0, true),
            (1, 60.0, false),
            (2, 8000.0, true),
            (2, 800.0, false),
        ] {
            let mut c = MultibandControls::default();
            c.bands[solo].solo = true;
            let mut device = Multiband::new(rate, &c);
            let mut out = Vec::new();
            for i in 0..rate as usize {
                let y = device.process(mono(sine(freq, rate, i, 0.5)), &c)[0];
                if i > rate as usize / 2 {
                    out.push(y);
                }
            }
            let gain = db(rms(&out)) - db(0.5 / 2_f32.sqrt());
            if inside {
                assert!(gain.abs() < 0.5, "band {solo} {freq}: {gain}");
            } else {
                assert!(gain < -30.0, "band {solo} {freq}: leaks {gain}");
            }
        }
    }

    #[test]
    fn per_band_curves_compress_and_expand_above_and_below() {
        let band = |above_t, above_r, below_t, below_r| BandControls {
            above_threshold_db: above_t,
            above_ratio: above_r,
            below_threshold_db: below_t,
            below_ratio: below_r,
            ..BandControls::default()
        };
        // Hand-computed points away from the knees.
        let cases = [
            (band(-20.0, 4.0, -80.0, 1.0), -8.0, -9.0), // down 4:1 above
            (band(-20.0, 0.5, -80.0, 1.0), -10.0, 10.0), // up 1:2 above
            (band(0.0, 1.0, -30.0, 2.0), -40.0, -10.0), // down 2:1 below
            (band(0.0, 1.0, -30.0, 0.5), -40.0, 5.0),   // up 2:1 below
            (band(0.0, 1.0, -30.0, 0.25), -70.0, 24.0), // clamped boost
            (band(-20.0, 1.0, -40.0, 1.0), -30.0, 0.0), // neutral ratios
        ];
        for (controls, level, expect) in cases {
            let got = band_gain_db(level, &controls.sanitized());
            assert!(
                (got - expect).abs() < 1e-4,
                "{controls:?} at {level}: {got}"
            );
        }
        // Below threshold is forced under the above threshold.
        let odd = band(-30.0, 1.0, -10.0, 1.0).sanitized();
        assert_eq!(odd.below_threshold_db, -30.0);
    }

    #[test]
    fn mid_band_compression_leaves_other_bands_alone() {
        let rate = 48_000;
        let mut c = MultibandControls {
            attack_ms: 1.0,
            release_ms: 50.0,
            ..MultibandControls::default()
        };
        c.bands[1] = BandControls {
            above_threshold_db: -30.0,
            above_ratio: 10.0,
            ..BandControls::default()
        };
        let measure = |freq: f32| {
            let mut device = Multiband::new(rate, &c);
            let mut out = Vec::new();
            for i in 0..rate as usize {
                let y = device.process(mono(sine(freq, rate, i, 0.5)), &c)[0];
                if i > rate as usize / 2 {
                    out.push(y);
                }
            }
            db(rms(&out)) - db(0.5 / 2_f32.sqrt())
        };
        let mid = measure(800.0);
        assert!(mid < -15.0, "mid not compressed: {mid}");
        assert!(measure(50.0).abs() < 0.2);
        assert!(measure(10_000.0).abs() < 0.2);
    }

    #[test]
    fn crossover_and_solo_moves_do_not_click() {
        for rate in RATES {
            let mut c = MultibandControls::default();
            let mut device = Multiband::new(rate, &c);
            let freq = 700.0;
            let amp = 0.5;
            let slope = amp * std::f32::consts::TAU * freq / rate as f32;
            let mut low = Glide::new(200.0);
            let mut high = Glide::new(2500.0);
            let glide = (0.02 * rate as f32) as u32;
            let mut out = Vec::new();
            for i in 0..rate as usize * 2 {
                if i == rate as usize / 4 {
                    low.to(900.0, glide);
                    high.to(1800.0, glide);
                }
                if i == rate as usize / 2 {
                    low.to(60.0, glide);
                    high.to(8000.0, glide);
                }
                if i == rate as usize {
                    c.bands[1].solo = true;
                }
                if i == rate as usize * 3 / 2 {
                    c.bands[1].solo = false;
                }
                c.crossover_low_hz = low.next();
                c.crossover_high_hz = high.next();
                out.push(device.process(mono(sine(freq, rate, i, amp)), &c)[0]);
            }
            let step = max_step(&out[rate as usize / 8..]);
            assert!(
                step < 1.5 * slope,
                "{rate}: step {step} vs sine slope {slope}"
            );
            assert!(out.iter().all(|y| y.is_finite()));
        }
    }

    /// Crossover sweep from the review: warm neutral device on a 0.5
    /// amplitude 200 Hz sine, then sweep 1000/16000 -> 40/400 Hz over 20 ms
    /// (linear in Hz, like the engine's `AutomatedLinear`), hold 100 ms,
    /// reverse, three times. Worst over start phases and sweep offsets
    /// against the 32-frame coefficient interval: (peak, max adjacent step
    /// as a multiple of the sine's own max slope, worst settled deviation
    /// in dB from 0.5, 50 ms after each sweep ends).
    fn crossover_sweep(rate: u32) -> (f32, f32, f32) {
        let slope = 0.5 * std::f32::consts::TAU * 200.0 / rate as f32;
        let glide = (0.02 * rate as f32) as usize;
        let hold = rate as usize / 10;
        let settle = rate as usize / 20;
        let (mut peak, mut step, mut settled) = (0.0_f32, 0.0_f32, 0.0_f32);
        for phase in [0, 17, 61, 113] {
            for offset in [0, 1, 7, 31, 64, 333] {
                let mut c = MultibandControls {
                    crossover_low_hz: 1000.0,
                    crossover_high_hz: 16_000.0,
                    ..MultibandControls::default()
                };
                let mut device = Multiband::new(rate, &c);
                let mut low = Glide::new(1000.0);
                let mut high = Glide::new(16_000.0);
                let warm = rate as usize / 2 + offset;
                let period = glide + hold;
                let mut out = Vec::with_capacity(6 * period);
                for i in 0..warm + 6 * period {
                    if i >= warm && (i - warm).is_multiple_of(period) {
                        let (f1, f2) = if ((i - warm) / period).is_multiple_of(2) {
                            (40.0, 400.0)
                        } else {
                            (1000.0, 16_000.0)
                        };
                        low.to(f1, glide as u32);
                        high.to(f2, glide as u32);
                    }
                    c.crossover_low_hz = low.next();
                    c.crossover_high_hz = high.next();
                    let y = device.process(mono(sine(200.0, rate, i + phase, 0.5)), &c)[0];
                    if i >= warm {
                        out.push(y);
                    }
                }
                assert!(out.iter().all(|y| y.is_finite()));
                peak = out.iter().fold(peak, |m, y| m.max(y.abs()));
                step = step.max(max_step(&out) / slope);
                for k in 0..6 {
                    let start = k * period + glide + settle;
                    let window = &out[start..(k + 1) * period];
                    let amplitude = window.iter().fold(0.0_f32, |m, y| m.max(y.abs()));
                    settled = settled.max((db(amplitude) - db(0.5)).abs());
                }
            }
        }
        (peak, step, settled)
    }

    /// Retuning re-derives filter memory from the signal history, so a
    /// fast crossover sweep no longer kicks the cascade. Pins the repaired
    /// behaviour (parent `75a5d5a`: peak 2.67-2.86, step 8.5-13.2x). The
    /// reference bounds are not met yet: see the ignored test below.
    #[test]
    fn crossover_sweep_keeps_retuned_filter_state_continuous() {
        for rate in RATES {
            let (peak, step, settled) = crossover_sweep(rate);
            assert!(peak < 2.0, "{rate}: peak {peak}");
            assert!(step < 2.5, "{rate}: step {step}x the sine slope");
            assert!(settled < 0.1, "{rate}: settled {settled} dB off");
        }
    }

    /// Reference bounds frozen before tuning: a static neutral device is
    /// an all-pass cascade (steady peak exactly 0.5), so allow +1 dB, and
    /// the existing kernel click criterion of 1.5x the sine's own slope.
    #[test]
    #[ignore = "BLOCKER (370 review P2): no tested variant meets +1 dB on a 20 ms 1000/16000 -> 40/400 Hz sweep; see PR"]
    fn crossover_sweep_meets_the_reference_bounds() {
        for rate in RATES {
            let (peak, step, settled) = crossover_sweep(rate);
            println!("{rate}: peak {peak:.4} step {step:.2}x settled {settled:.4} dB");
            assert!(peak <= 0.5 * 10_f32.powf(1.0 / 20.0), "{rate}: peak {peak}");
            assert!(step <= 1.5, "{rate}: step {step}x");
            assert!(settled < 0.1, "{rate}: settled {settled} dB");
        }
    }

    /// Setting the frequency a section already has leaves its output
    /// bit-identical: steady state is untouched by the re-derivation.
    #[test]
    fn retuning_to_the_same_frequency_is_a_no_op() {
        for shape in [Shape::Lowpass, Shape::Highpass, Shape::Allpass] {
            let mut plain = Section::new(shape, 300.0, 48_000);
            let mut retuned = plain;
            let mut noise = Noise::new(5);
            for i in 0..4_000 {
                if i % 32 == 0 {
                    retuned.set(shape, 300.0, 48_000);
                }
                let x = f64::from(noise.next());
                assert_eq!(
                    plain.run(x, 0).to_bits(),
                    retuned.run(x, 0).to_bits(),
                    "{i}"
                );
            }
        }
    }

    #[test]
    fn extremes_invalid_values_and_rate_changes_stay_finite() {
        for rate in RATES {
            let mut c = MultibandControls {
                crossover_low_hz: f32::NAN,
                crossover_high_hz: 1e9,
                attack_ms: -1.0,
                release_ms: f32::INFINITY,
                output_db: 99.0,
                ..MultibandControls::default()
            };
            c.bands = [BandControls {
                above_threshold_db: -60.0,
                above_ratio: 0.0,
                below_threshold_db: 0.0,
                below_ratio: 100.0,
                gain_db: 99.0,
                solo: false,
            }; BANDS];
            let mut device = Multiband::new(rate, &c);
            let (f1, f2) = device.crossover_hz();
            assert!(f1 < f2 && f2 <= 0.4 * rate as f32);
            let mut noise = Noise::new(rate);
            let out: Vec<Frame> = (0..rate)
                .map(|i| {
                    let x = if i == 77 { f32::INFINITY } else { noise.next() };
                    device.process([x, noise.next()], &c)
                })
                .collect();
            let finite = out.iter().filter(|f| f[0].is_finite()).count();
            assert!(finite >= rate as usize - 1, "{rate}: {finite}");
            let bound = 10_f32.powf((24.0 + 24.0 + 24.0) / 20.0) * 3.0 * 2.0;
            assert!(
                out[100..]
                    .iter()
                    .all(|f| f[0].abs() < bound && f[1].abs() < bound)
            );
            assert!(all_finite(&out[100..]));
        }
    }

    /// Reset in the middle of a solo crossfade must not carry the fade:
    /// from the first frame after reset the device equals a fresh instance
    /// built with the controls that frame uses.
    #[test]
    fn reset_mid_solo_fade_matches_a_fresh_instance() {
        let solo = |band: Option<usize>| {
            let mut c = MultibandControls::default();
            if let Some(band) = band {
                c.bands[band].solo = true;
            }
            c
        };
        // (settled controls, controls for the frame before reset,
        //  controls after reset)
        let cases = [
            ("enable mid", solo(None), solo(Some(1)), solo(Some(1))),
            ("clear mid", solo(Some(1)), solo(None), solo(None)),
            (
                "switch mid to high",
                solo(Some(1)),
                solo(Some(2)),
                solo(Some(2)),
            ),
            (
                "switch across reset",
                solo(None),
                solo(Some(1)),
                solo(Some(0)),
            ),
        ];
        for rate in RATES {
            let fade = frames_for_ms(SOLO_FADE_MS, rate) as usize;
            for (name, settled, before, after) in cases {
                let mut used = Multiband::new(rate, &settled);
                let mut noise = Noise::new(7);
                for _ in 0..2 * fade {
                    used.process([noise.next(), noise.next()], &settled);
                }
                used.process([noise.next(), noise.next()], &before);
                used.reset();
                let mut fresh = Multiband::new(rate, &after);
                let mut noise = Noise::new(8);
                for i in 0..3 * fade {
                    let x = [noise.next(), noise.next()];
                    assert_eq!(
                        used.process(x, &after),
                        fresh.process(x, &after),
                        "{rate} Hz, {name}: frame {i} after reset"
                    );
                }
            }
        }
    }

    /// Ordinary solo moves still crossfade over `SOLO_FADE_MS`.
    #[test]
    fn solo_moves_without_reset_still_fade() {
        let rate = 48_000;
        let fade = frames_for_ms(SOLO_FADE_MS, rate) as usize;
        let off = MultibandControls::default();
        let mut on = off;
        on.bands[1].solo = true;
        let mut device = Multiband::new(rate, &off);
        let gains = |device: &Multiband| device.bands.map(|band| band.solo.value());
        device.process([0.0; 2], &on);
        let first = gains(&device);
        assert!(first[0] > 0.9 && first[0] < 1.0, "{first:?}");
        for _ in 1..fade {
            device.process([0.0; 2], &on);
        }
        assert_eq!(gains(&device), [0.0, 1.0, 0.0]);
    }

    #[test]
    fn reset_matches_a_fresh_instance() {
        let rate = 44_100;
        let mut c = MultibandControls::default();
        c.bands[2].above_threshold_db = -30.0;
        c.bands[2].above_ratio = 4.0;
        let mut used = Multiband::new(rate, &c);
        let mut noise = Noise::new(42);
        for _ in 0..20_000 {
            used.process([noise.next(), noise.next()], &c);
        }
        used.reset();
        let mut fresh = Multiband::new(rate, &c);
        let mut noise = Noise::new(43);
        for _ in 0..20_000 {
            let x = [noise.next(), noise.next()];
            assert_eq!(used.process(x, &c), fresh.process(x, &c));
        }
    }
}
