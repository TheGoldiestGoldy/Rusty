// SPDX-License-Identifier: GPL-3.0-or-later
//! GLUE: feed-forward VCA-style bus compressor with stepped ratios 2/4/10,
//! a reduction range, parallel mix and an optional soft clip (contract
//! section 2.3). Original implementation. The knee and dB-domain
//! ballistics are COMP's; the self-key detector adds the KEY path's
//! 15 ms hold / 30 ms fall so a bus does not sag or ripple on bass.

use super::common::{
    Ballistic, Frame, KNEE_DB, PeakHold, db_to_amp, finite_or, knee, level_db, linked_peak,
};

/// The stepped ratios, N:1.
pub const RATIOS: [f32; 3] = [2.0, 4.0, 10.0];
/// Soft-clip knee, linear (-6.02 dBFS).
pub const CLIP_KNEE: f32 = 0.5;

/// Per-sample control values, already smoothed by the caller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlueControls {
    /// dBFS, -40..=0.
    pub threshold_db: f32,
    /// Snaps to the nearest of [`RATIOS`].
    pub ratio: f32,
    /// ms, 0.1..=30.
    pub attack_ms: f32,
    /// ms, 50..=1200.
    pub release_ms: f32,
    /// dB, 0..=24.
    pub makeup_db: f32,
    /// Deepest reduction allowed, dB, 0..=24.
    pub range_db: f32,
    /// Soft clip on the output.
    pub clip: bool,
    /// 0 = dry, 1 = compressed.
    pub mix: f32,
}

impl Default for GlueControls {
    fn default() -> Self {
        Self {
            threshold_db: -10.0,
            ratio: 4.0,
            attack_ms: 10.0,
            release_ms: 300.0,
            makeup_db: 0.0,
            range_db: 24.0,
            clip: false,
            mix: 1.0,
        }
    }
}

/// Nearest stepped ratio (ties go to the lower step).
pub fn snap_ratio(ratio: f32) -> f32 {
    let ratio = finite_or(ratio, 4.0);
    RATIOS.iter().copied().fold(RATIOS[0], |best, step| {
        if (step - ratio).abs() < (best - ratio).abs() {
            step
        } else {
            best
        }
    })
}

impl GlueControls {
    pub fn sanitized(self) -> Self {
        let d = Self::default();
        Self {
            threshold_db: finite_or(self.threshold_db, d.threshold_db).clamp(-40.0, 0.0),
            ratio: snap_ratio(self.ratio),
            attack_ms: finite_or(self.attack_ms, d.attack_ms).clamp(0.1, 30.0),
            release_ms: finite_or(self.release_ms, d.release_ms).clamp(50.0, 1200.0),
            makeup_db: finite_or(self.makeup_db, d.makeup_db).clamp(0.0, 24.0),
            range_db: finite_or(self.range_db, d.range_db).clamp(0.0, 24.0),
            clip: self.clip,
            mix: finite_or(self.mix, d.mix).clamp(0.0, 1.0),
        }
    }
}

/// Static gain computer: reduction in positive dB for a level in dBFS.
pub fn glue_reduction_db(level_db: f32, threshold_db: f32, ratio: f32, range_db: f32) -> f32 {
    knee(level_db - threshold_db, 1.0 - 1.0 / ratio, KNEE_DB).min(range_db)
}

/// Soft clip: linear to [`CLIP_KNEE`], then a tanh shoulder approaching
/// full scale. Continuous in value and slope; `|clip(v)| <= 1` (`f32`
/// `tanh` reaches exactly 1.0 for large arguments).
#[inline]
pub fn soft_clip(v: f32) -> f32 {
    let a = v.abs();
    if a <= CLIP_KNEE || !a.is_finite() {
        return v;
    }
    let span = 1.0 - CLIP_KNEE;
    (CLIP_KNEE + span * ((a - CLIP_KNEE) / span).tanh()).copysign(v)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glue {
    rate: u32,
    detector: PeakHold,
    attack: Ballistic,
    release: Ballistic,
    /// Smoothed reduction, positive dB.
    reduction_db: f32,
    peak_reduction_db: f32,
    makeup_db: f32,
    makeup: f32,
}

impl Glue {
    pub fn new(rate: u32) -> Self {
        let d = GlueControls::default();
        Self {
            rate,
            detector: PeakHold::new(rate),
            attack: Ballistic::new(d.attack_ms, rate),
            release: Ballistic::new(d.release_ms, rate),
            reduction_db: 0.0,
            peak_reduction_db: 0.0,
            makeup_db: 0.0,
            makeup: 1.0,
        }
    }

    pub fn reduction_db(&self) -> f32 {
        self.reduction_db
    }

    /// Self-keyed: linked peak through the KEY-style hold.
    #[inline]
    pub fn process(&mut self, frame: Frame, controls: &GlueControls) -> Frame {
        let level = self.detector.next(linked_peak(frame));
        self.run(frame, level, controls)
    }

    /// Keyed from the shared KEY path's held level (optional; contract 5).
    #[inline]
    pub fn process_keyed(
        &mut self,
        frame: Frame,
        key_level: f32,
        controls: &GlueControls,
    ) -> Frame {
        let level = if key_level.is_finite() {
            key_level.abs()
        } else {
            0.0
        };
        self.run(frame, level, controls)
    }

    #[inline]
    fn run(&mut self, frame: Frame, level: f32, controls: &GlueControls) -> Frame {
        let c = controls.sanitized();
        let target = glue_reduction_db(level_db(level), c.threshold_db, c.ratio, c.range_db);
        let coeff = if target > self.reduction_db {
            self.attack.get(c.attack_ms, self.rate)
        } else {
            self.release.get(c.release_ms, self.rate)
        };
        self.reduction_db = target + (self.reduction_db - target) * coeff;
        if self.reduction_db < 1e-6 {
            self.reduction_db = 0.0;
        }
        self.peak_reduction_db = self.peak_reduction_db.max(self.reduction_db);
        if c.makeup_db != self.makeup_db {
            self.makeup_db = c.makeup_db;
            self.makeup = db_to_amp(c.makeup_db);
        }
        let mut out = frame;
        if c.mix > 0.0 {
            let wet = if self.reduction_db > 0.0 {
                db_to_amp(-self.reduction_db) * self.makeup
            } else {
                self.makeup
            };
            let g = 1.0 - c.mix + c.mix * wet;
            out = [frame[0] * g, frame[1] * g];
        }
        if c.clip {
            out = [soft_clip(out[0]), soft_clip(out[1])];
        }
        out
    }

    /// Deepest reduction since the last read, positive dB (COMP's meter).
    pub fn take_reduction_db(&mut self) -> f32 {
        let db = self.peak_reduction_db;
        self.peak_reduction_db = self.reduction_db;
        db
    }

    pub fn reset(&mut self) {
        self.detector.reset();
        self.reduction_db = 0.0;
        self.peak_reduction_db = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::super::common::{KEY_HOLD_MS, frames_for_ms};
    use super::super::test_support::{Noise, RATES, all_finite, mono, sine};
    use super::*;

    #[test]
    fn static_curve_hits_known_points_for_each_ratio() {
        // Threshold -20, 6 dB knee. Independent hand values.
        let points = [
            (2.0, -30.0, 0.0),
            (2.0, -23.0, 0.0),
            (2.0, -20.0, 0.5 * 9.0 / 12.0),
            (2.0, -10.0, 5.0),
            (4.0, -10.0, 7.5),
            (4.0, 0.0, 15.0),
            (10.0, -10.0, 9.0),
            (10.0, 0.0, 18.0),
        ];
        for (ratio, input, expect) in points {
            let got = glue_reduction_db(input, -20.0, ratio, 24.0);
            assert!(
                (got - expect).abs() < 1e-5,
                "{ratio}:1 at {input}: {got} != {expect}"
            );
        }
        // Range caps the reduction.
        assert_eq!(glue_reduction_db(0.0, -20.0, 10.0, 6.0), 6.0);
        assert_eq!(snap_ratio(3.0), 2.0);
        assert_eq!(snap_ratio(3.1), 4.0);
        assert_eq!(snap_ratio(100.0), 10.0);
        assert_eq!(snap_ratio(f32::NAN), 4.0);
    }

    #[test]
    fn steady_level_settles_exactly_at_the_static_curve() {
        // DC isolates the gain computer from detector ripple.
        for rate in RATES {
            for ratio in RATIOS {
                for level in [0.05_f32, 0.25, 0.5, 1.0] {
                    let c = GlueControls {
                        threshold_db: -20.0,
                        ratio,
                        attack_ms: 1.0,
                        release_ms: 50.0,
                        ..GlueControls::default()
                    };
                    let mut glue = Glue::new(rate);
                    let mut y = [0.0; 2];
                    for _ in 0..rate / 2 {
                        y = glue.process([level, -level], &c);
                    }
                    let expect = glue_reduction_db(level_db(level), -20.0, ratio, 24.0);
                    assert!(
                        (glue.reduction_db() - expect).abs() < 1e-3,
                        "{rate} {ratio} {level}"
                    );
                    let gain_db = level_db(y[0].abs()) - level_db(level);
                    assert!((gain_db + expect).abs() < 1e-3);
                }
            }
        }
    }

    #[test]
    fn steady_sine_settles_at_the_static_curve_of_its_peak() {
        // The held detector reads a steady sine's peak, so the reduction
        // matches the static curve at that peak without the sag a raw
        // per-sample peak would give (1.1-1.7 dB measured before the hold).
        for rate in RATES {
            for ratio in RATIOS {
                let c = GlueControls {
                    threshold_db: -20.0,
                    ratio,
                    attack_ms: 10.0,
                    release_ms: 50.0,
                    ..GlueControls::default()
                };
                let mut glue = Glue::new(rate);
                for i in 0..rate as usize {
                    glue.process(mono(sine(100.0, rate, i, 0.5)), &c);
                }
                let expect = glue_reduction_db(level_db(0.5), -20.0, ratio, 24.0);
                let sag = expect - glue.reduction_db();
                assert!(sag.abs() < 0.1, "{rate} {ratio}: sag {sag} dB");
            }
        }
    }

    #[test]
    fn attack_and_release_follow_their_time_constants() {
        // Keyed with an instantaneous level step, so only the gain
        // ballistics act (the self-key hold is tested separately).
        for rate in RATES {
            let c = GlueControls {
                threshold_db: -30.0,
                ratio: 10.0,
                attack_ms: 10.0,
                release_ms: 100.0,
                ..GlueControls::default()
            };
            let mut glue = Glue::new(rate);
            let target = glue_reduction_db(0.0, -30.0, 10.0, 24.0);
            let attack_frames = (0.010 * rate as f32).round() as usize;
            for _ in 0..attack_frames {
                glue.process_keyed(mono(0.5), 1.0, &c);
            }
            let reached = glue.reduction_db() / target;
            assert!((reached - 0.632).abs() < 0.01, "{rate} attack {reached}");
            for _ in 0..rate {
                glue.process_keyed(mono(0.5), 1.0, &c);
            }
            let start = glue.reduction_db();
            let release_frames = (0.100 * rate as f32).round() as usize;
            for _ in 0..release_frames {
                glue.process_keyed(mono(0.5), 0.0, &c);
            }
            let fell = glue.reduction_db() / start;
            assert!((fell - 0.368).abs() < 0.01, "{rate} release {fell}");
        }
    }

    #[test]
    fn self_key_holds_15_ms_before_the_release_starts() {
        let rate = 48_000;
        let c = GlueControls {
            threshold_db: -10.0,
            ratio: 10.0,
            attack_ms: 0.1,
            release_ms: 50.0,
            ..GlueControls::default()
        };
        let mut glue = Glue::new(rate);
        for _ in 0..rate {
            glue.process(mono(1.0), &c);
        }
        let full = glue.reduction_db();
        let hold = frames_for_ms(KEY_HOLD_MS, rate);
        for _ in 0..hold {
            glue.process(mono(0.0), &c);
        }
        assert_eq!(glue.reduction_db(), full);
        for _ in 0..rate / 100 {
            glue.process(mono(0.0), &c);
        }
        assert!(glue.reduction_db() < full);
    }

    #[test]
    fn mix_endpoints_and_parallel_blend() {
        let rate = 48_000;
        let base = GlueControls {
            threshold_db: -30.0,
            ratio: 10.0,
            attack_ms: 0.1,
            ..GlueControls::default()
        };
        let mut dry = Glue::new(rate);
        let mut noise = Noise::new(11);
        for _ in 0..rate {
            let x = [noise.next(), noise.next()];
            assert_eq!(dry.process(x, &GlueControls { mix: 0.0, ..base }), x);
        }
        // Half mix = average of dry and fully wet gains.
        let mut wet = Glue::new(rate);
        let mut half = Glue::new(rate);
        for _ in 0..rate {
            let y_wet = wet.process(mono(0.8), &base)[0];
            let y_half = half.process(mono(0.8), &GlueControls { mix: 0.5, ..base })[0];
            assert!((y_half - 0.5 * (0.8 + y_wet)).abs() < 1e-6);
        }
    }

    #[test]
    fn soft_clip_is_continuous_monotonic_and_bounded() {
        let mut last = soft_clip(-8.0);
        let mut v = -8.0_f32;
        while v <= 8.0 {
            let y = soft_clip(v);
            assert!(y >= last, "not monotonic at {v}");
            assert!(y.abs() <= 1.0);
            last = y;
            v += 0.0005;
        }
        // Slope continuity at the knee.
        let h = 1e-3;
        let below = (soft_clip(CLIP_KNEE) - soft_clip(CLIP_KNEE - h)) / h;
        let above = (soft_clip(CLIP_KNEE + h) - soft_clip(CLIP_KNEE)) / h;
        assert!((below - above).abs() < 0.01);
        assert_eq!(soft_clip(0.3), 0.3);
        // Independent value: tanh(1) shoulder at v = 1.0.
        assert!((soft_clip(1.0) - (0.5 + 0.5 * 1.0_f32.tanh())).abs() < 1e-6);
    }

    #[test]
    fn clip_keeps_hot_bus_peaks_under_full_scale() {
        let rate = 44_100;
        let c = GlueControls {
            threshold_db: 0.0,
            makeup_db: 24.0,
            clip: true,
            ..GlueControls::default()
        };
        let mut glue = Glue::new(rate);
        let mut noise = Noise::new(5);
        for _ in 0..rate {
            let y = glue.process([noise.next(), noise.next()], &c);
            assert!(y[0].abs() <= 1.0 && y[1].abs() <= 1.0);
        }
    }

    #[test]
    fn stereo_linked_gain_does_not_move_the_image() {
        let rate = 48_000;
        let c = GlueControls {
            threshold_db: -30.0,
            ..GlueControls::default()
        };
        let mut glue = Glue::new(rate);
        for i in 0..rate as usize {
            let left = sine(100.0, rate, i, 0.9);
            let y = glue.process([left, 0.1], &c);
            let g = y[1] / 0.1;
            assert!((y[0] - left * g).abs() < 1e-6);
        }
    }

    #[test]
    fn extremes_and_bad_values_stay_finite_and_reset_is_fresh() {
        let rate = 96_000;
        let bad = GlueControls {
            threshold_db: f32::NEG_INFINITY,
            ratio: f32::NAN,
            attack_ms: 0.0,
            release_ms: 1e12,
            makeup_db: f32::NAN,
            range_db: -3.0,
            clip: true,
            mix: f32::INFINITY,
        };
        let mut glue = Glue::new(rate);
        let mut noise = Noise::new(9);
        let out: Vec<Frame> = (0..rate)
            .map(|_| glue.process([noise.next() * 4.0, noise.next()], &bad))
            .collect();
        assert!(all_finite(&out));
        let c = GlueControls::default();
        glue.reset();
        let mut fresh = Glue::new(rate);
        for i in 0..10_000 {
            let x = mono(sine(60.0, rate, i, 0.9));
            assert_eq!(glue.process(x, &c), fresh.process(x, &c));
        }
    }
}
