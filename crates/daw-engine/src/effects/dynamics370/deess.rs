// SPDX-License-Identifier: GPL-3.0-or-later
//! DE-ESS: split-band de-esser. One LR4 crossover at 2-12 kHz; the high
//! band drives a 4:1 detector and only the high band is turned down
//! (contract section 2.5). Listen plays the band the detector hears.

use super::common::{
    Ballistic, COEFF_INTERVAL, Frame, KNEE_DB, Lr4, db_to_amp, finite_or, knee, level_db,
    linked_peak, safe_frequency,
};

/// Fixed detector ratio.
pub const RATIO: f32 = 4.0;
/// Fixed ballistics, ms.
pub const ATTACK_MS: f32 = 0.5;
pub const RELEASE_MS: f32 = 60.0;

/// Per-sample control values, already smoothed by the caller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeEssControls {
    /// Split frequency, Hz, 2000..=12000.
    pub frequency_hz: f32,
    /// dBFS, -60..=0.
    pub threshold_db: f32,
    /// Deepest reduction, dB, 0..=24.
    pub range_db: f32,
    /// Output the detector band instead of the processed signal.
    pub listen: bool,
}

impl Default for DeEssControls {
    fn default() -> Self {
        Self {
            frequency_hz: 6000.0,
            threshold_db: -30.0,
            range_db: 12.0,
            listen: false,
        }
    }
}

impl DeEssControls {
    pub fn sanitized(self) -> Self {
        let d = Self::default();
        Self {
            frequency_hz: finite_or(self.frequency_hz, d.frequency_hz).clamp(2000.0, 12_000.0),
            threshold_db: finite_or(self.threshold_db, d.threshold_db).clamp(-60.0, 0.0),
            range_db: finite_or(self.range_db, d.range_db).clamp(0.0, 24.0),
            listen: self.listen,
        }
    }
}

/// Static reduction in positive dB for a high-band level in dBFS.
pub fn deess_reduction_db(level_db: f32, threshold_db: f32, range_db: f32) -> f32 {
    knee(level_db - threshold_db, 1.0 - 1.0 / RATIO, KNEE_DB).min(range_db)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeEss {
    rate: u32,
    split: Lr4,
    countdown: u32,
    attack: f32,
    release: f32,
    reduction_db: f32,
    peak_reduction_db: f32,
}

impl DeEss {
    pub fn new(rate: u32, controls: &DeEssControls) -> Self {
        let c = controls.sanitized();
        Self {
            rate,
            split: Lr4::new(safe_frequency(c.frequency_hz, rate), rate),
            countdown: 0,
            attack: Ballistic::new(ATTACK_MS, rate).get(ATTACK_MS, rate),
            release: Ballistic::new(RELEASE_MS, rate).get(RELEASE_MS, rate),
            reduction_db: 0.0,
            peak_reduction_db: 0.0,
        }
    }

    pub fn frequency_hz(&self) -> f32 {
        self.split.freq()
    }

    pub fn reduction_db(&self) -> f32 {
        self.reduction_db
    }

    #[inline]
    pub fn process(&mut self, frame: Frame, controls: &DeEssControls) -> Frame {
        let c = controls.sanitized();
        if self.countdown == 0 {
            let freq = safe_frequency(c.frequency_hz, self.rate);
            if freq != self.split.freq() {
                self.split.set(freq, self.rate);
            }
            self.countdown = COEFF_INTERVAL;
        }
        self.countdown -= 1;
        let (low_l, high_l) = self.split.split(f64::from(frame[0]), 0);
        let (low_r, high_r) = self.split.split(f64::from(frame[1]), 1);
        let high = [high_l as f32, high_r as f32];
        let target = deess_reduction_db(level_db(linked_peak(high)), c.threshold_db, c.range_db);
        let coeff = if target > self.reduction_db {
            self.attack
        } else {
            self.release
        };
        self.reduction_db = target + (self.reduction_db - target) * coeff;
        if self.reduction_db < 1e-6 {
            self.reduction_db = 0.0;
        }
        self.peak_reduction_db = self.peak_reduction_db.max(self.reduction_db);
        if c.listen {
            return high;
        }
        let g = if self.reduction_db > 0.0 {
            f64::from(db_to_amp(-self.reduction_db))
        } else {
            1.0
        };
        [(low_l + g * high_l) as f32, (low_r + g * high_r) as f32]
    }

    /// Deepest reduction since the last read, positive dB.
    pub fn take_reduction_db(&mut self) -> f32 {
        let db = self.peak_reduction_db;
        self.peak_reduction_db = self.reduction_db;
        db
    }

    pub fn reset(&mut self) {
        self.split.reset();
        self.countdown = 0;
        self.reduction_db = 0.0;
        self.peak_reduction_db = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{
        Glide, Noise, RATES, all_finite, db, max_step, mono, rms, sine, tone_amplitude,
    };
    use super::*;

    /// 300 Hz "voice" at -12 dBFS plus 7 kHz "sibilance" at `ess` peak.
    fn voice(rate: u32, i: usize, ess: f32) -> f32 {
        sine(300.0, rate, i, 0.25) + sine(7000.0, rate, i, ess)
    }

    fn render(rate: u32, c: &DeEssControls, ess: f32, seconds: f32) -> Vec<f32> {
        render_with_reduction(rate, c, ess, seconds).0
    }

    fn render_with_reduction(
        rate: u32,
        c: &DeEssControls,
        ess: f32,
        seconds: f32,
    ) -> (Vec<f32>, f32) {
        let mut device = DeEss::new(rate, c);
        let out = (0..(seconds * rate as f32) as usize)
            .map(|i| device.process(mono(voice(rate, i, ess)), c)[0])
            .collect();
        (out, device.reduction_db())
    }

    /// Independent oracle: LR4 magnitudes of a bilinear-transform
    /// Butterworth pair, `|LP4| = 1/(1+u^4)`, `|HP4| = u^4/(1+u^4)` with
    /// the prewarped ratio `u = tan(pi f/fs) / tan(pi fc/fs)`.
    fn lr4_magnitudes(freq: f32, crossover: f32, rate: u32) -> (f32, f32) {
        let warp = |f: f32| (std::f64::consts::PI * f64::from(f) / f64::from(rate)).tan();
        let u4 = (warp(freq) / warp(crossover)).powi(4);
        ((1.0 / (1.0 + u4)) as f32, (u4 / (1.0 + u4)) as f32)
    }

    #[test]
    fn reduces_the_sibilant_band_and_retains_the_low_band() {
        for rate in RATES {
            let c = DeEssControls {
                frequency_hz: 4000.0,
                threshold_db: -30.0,
                range_db: 24.0,
                listen: false,
            };
            let (out, reduction) = render_with_reduction(rate, &c, 0.5, 1.0);
            let tail = &out[rate as usize / 2..];
            let low = db(tone_amplitude(tail, 300.0, rate)) - db(0.25);
            let ess = db(tone_amplitude(tail, 7000.0, rate)) - db(0.5);
            assert!(low.abs() < 0.1, "{rate}: low band moved {low} dB");
            // The high band peaks near -6 dBFS: 4:1 over -30 dB = 18 dB.
            let expect_reduction = deess_reduction_db(-6.02, -30.0, 24.0);
            assert!(
                (reduction - expect_reduction).abs() < 1.0,
                "{rate}: reduction {reduction} vs {expect_reduction}"
            );
            // Only the high band is turned down; the low band's LR4 skirt
            // at 7 kHz is not, which bounds what any split de-esser can do.
            let (lp, hp) = lr4_magnitudes(7000.0, 4000.0, rate);
            let expect = db(lp + db_to_amp(-reduction) * hp);
            assert!(
                (ess - expect).abs() < 0.3,
                "{rate}: {ess} vs oracle {expect}"
            );
            assert!(ess < -6.0, "{rate}: sibilance only {ess} dB");
        }
    }

    #[test]
    fn quiet_sibilance_below_threshold_is_untouched_in_magnitude() {
        for rate in RATES {
            let c = DeEssControls {
                threshold_db: -10.0,
                ..DeEssControls::default()
            };
            let out = render(rate, &c, 0.05, 1.0);
            let tail = &out[rate as usize / 2..];
            let ess = db(tone_amplitude(tail, 7000.0, rate)) - db(0.05);
            let low = db(tone_amplitude(tail, 300.0, rate)) - db(0.25);
            assert!(ess.abs() < 0.1 && low.abs() < 0.1, "{rate}: {ess} {low}");
        }
    }

    #[test]
    fn range_bounds_the_reduction_and_zero_range_is_flat() {
        let rate = 48_000;
        for range in [0.0, 3.0, 9.0] {
            let c = DeEssControls {
                frequency_hz: 4000.0,
                threshold_db: -60.0,
                range_db: range,
                listen: false,
            };
            let out = render(rate, &c, 0.5, 1.0);
            let ess = db(tone_amplitude(&out[rate as usize / 2..], 7000.0, rate)) - db(0.5);
            let (lp, hp) = lr4_magnitudes(7000.0, 4000.0, rate);
            let expect = db(lp + db_to_amp(-range) * hp);
            assert!(
                (ess - expect).abs() < 0.15,
                "range {range}: {ess} vs {expect}"
            );
        }
        assert_eq!(deess_reduction_db(0.0, -60.0, 0.0), 0.0);
        assert!((deess_reduction_db(-10.0, -30.0, 24.0) - 15.0).abs() < 1e-5);
    }

    #[test]
    fn listen_outputs_only_the_detector_band() {
        for rate in RATES {
            let c = DeEssControls {
                frequency_hz: 4000.0,
                listen: true,
                ..DeEssControls::default()
            };
            let out = render(rate, &c, 0.5, 1.0);
            let tail = &out[rate as usize / 2..];
            assert!(db(tone_amplitude(tail, 300.0, rate)) < -60.0, "{rate}");
            let ess = db(tone_amplitude(tail, 7000.0, rate)) - db(0.5);
            let expect = db(lr4_magnitudes(7000.0, 4000.0, rate).1);
            assert!(
                (ess - expect).abs() < 0.1,
                "{rate}: listen band {ess} vs {expect}"
            );
        }
    }

    #[test]
    fn frequency_endpoints_and_sweeps_are_valid_and_smooth() {
        for rate in RATES {
            for (freq, expect) in [
                (1000.0, 2000.0),
                (2000.0, 2000.0),
                (12_000.0, 12_000.0),
                (1e6, 12_000.0),
            ] {
                let device = DeEss::new(
                    rate,
                    &DeEssControls {
                        frequency_hz: freq,
                        ..DeEssControls::default()
                    },
                );
                assert_eq!(device.frequency_hz(), expect, "{rate} {freq}");
            }
            let mut c = DeEssControls::default();
            let mut device = DeEss::new(rate, &c);
            let mut glide = Glide::new(2000.0);
            glide.to(12_000.0, rate / 2);
            let mut out = Vec::new();
            for i in 0..rate as usize {
                c.frequency_hz = glide.next();
                out.push(device.process(mono(sine(500.0, rate, i, 0.5)), &c)[0]);
            }
            let slope = 0.5 * std::f32::consts::TAU * 500.0 / rate as f32;
            assert!(max_step(&out[rate as usize / 10..]) < 1.5 * slope, "{rate}");
        }
    }

    #[test]
    fn bad_values_and_noise_stay_finite_and_reset_is_fresh() {
        let rate = 88_200;
        let bad = DeEssControls {
            frequency_hz: f32::NAN,
            threshold_db: f32::NEG_INFINITY,
            range_db: f32::NAN,
            listen: false,
        };
        let mut device = DeEss::new(rate, &bad);
        let mut noise = Noise::new(17);
        let out: Vec<Frame> = (0..rate)
            .map(|_| device.process([noise.next() * 2.0, noise.next()], &bad))
            .collect();
        assert!(all_finite(&out));
        device.reset();
        let mut fresh = DeEss::new(rate, &bad);
        for i in 0..5000 {
            let x = mono(voice(rate, i, 0.3));
            assert_eq!(device.process(x, &bad), fresh.process(x, &bad));
        }
        assert!(rms(&out.iter().map(|f| f[0]).collect::<Vec<_>>()) > 0.1);
    }
}
