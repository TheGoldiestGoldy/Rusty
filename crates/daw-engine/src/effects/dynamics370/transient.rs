// SPDX-License-Identifier: GPL-3.0-or-later
//! TRANSIENT: split the signal into a transient part `w·x` and a sustain
//! part `(1 - w)·x` that always sum to `x`, and give each its own gain
//! (contract section 2.2). Neutral controls return the input bit-exact.

use super::common::{Frame, PeakHold, coefficient, finite_or, linked_peak};

/// Fast follower attack, ms.
pub const FAST_ATTACK_MS: f32 = 0.5;
/// Slow follower attack, ms.
pub const SLOW_ATTACK_MS: f32 = 15.0;
/// Release of both followers, ms.
pub const RELEASE_MS: f32 = 20.0;
/// Fast-over-slow difference that counts as a full transient, dB.
pub const FULL_TRANSIENT_DB: f32 = 6.0;
/// Gain of a component at ±100 %, dB.
pub const MAX_COMPONENT_DB: f32 = 12.0;
/// Offset that keeps the follower ratio finite in silence (-120 dBFS).
const EPSILON: f32 = 1e-6;

/// Per-sample control values, already smoothed by the caller.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TransientControls {
    /// Transient component, -1..=1 (±100 % = ±12 dB).
    pub attack: f32,
    /// Sustain component, -1..=1 (±100 % = ±12 dB).
    pub sustain: f32,
}

impl TransientControls {
    pub fn sanitized(self) -> Self {
        Self {
            attack: finite_or(self.attack, 0.0).clamp(-1.0, 1.0),
            sustain: finite_or(self.sustain, 0.0).clamp(-1.0, 1.0),
        }
    }
}

/// Linear gain of a component control.
#[inline]
pub fn component_gain(amount: f32) -> f32 {
    if amount == 0.0 {
        1.0
    } else {
        10_f32.powf(amount * MAX_COMPONENT_DB / 20.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transient {
    detector: PeakHold,
    fast: f32,
    slow: f32,
    fast_attack: f32,
    slow_attack: f32,
    release: f32,
    weight: f32,
    /// Controls whose gains are cached in `gains`.
    cached: TransientControls,
    gains: (f32, f32),
}

impl Transient {
    pub fn new(rate: u32) -> Self {
        Self {
            detector: PeakHold::new(rate),
            fast: 0.0,
            slow: 0.0,
            fast_attack: coefficient(FAST_ATTACK_MS, rate),
            slow_attack: coefficient(SLOW_ATTACK_MS, rate),
            release: coefficient(RELEASE_MS, rate),
            weight: 0.0,
            cached: TransientControls::default(),
            gains: (1.0, 1.0),
        }
    }

    /// Transient weight of the last frame, 0..=1 (for a meter).
    pub fn weight(&self) -> f32 {
        self.weight
    }

    #[inline]
    fn follow(env: f32, level: f32, attack: f32, release: f32) -> f32 {
        let c = if level > env { attack } else { release };
        let next = level + (env - level) * c;
        if next < 1e-12 { 0.0 } else { next }
    }

    #[inline]
    pub fn process(&mut self, frame: Frame, controls: &TransientControls) -> Frame {
        let c = controls.sanitized();
        if c != self.cached {
            self.cached = c;
            self.gains = (component_gain(c.attack), component_gain(c.sustain));
        }
        let level = self.detector.next(linked_peak(frame));
        self.fast = Self::follow(self.fast, level, self.fast_attack, self.release);
        self.slow = Self::follow(self.slow, level, self.slow_attack, self.release);
        let difference_db = 20.0 * ((self.fast + EPSILON) / (self.slow + EPSILON)).log10();
        self.weight = (difference_db / FULL_TRANSIENT_DB).clamp(0.0, 1.0);
        let (attack, sustain) = self.gains;
        if attack == 1.0 && sustain == 1.0 {
            return frame;
        }
        let g = sustain + self.weight * (attack - sustain);
        [frame[0] * g, frame[1] * g]
    }

    pub fn reset(&mut self) {
        self.detector.reset();
        self.fast = 0.0;
        self.slow = 0.0;
        self.weight = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{Noise, RATES, all_finite, db, mono, rms, sine};
    use super::*;

    /// A decaying 180 Hz "drum hit" every 250 ms with a steady pad under it.
    fn hits(rate: u32, i: usize) -> f32 {
        let period = rate as usize / 4;
        let t = (i % period) as f32 / rate as f32;
        let hit = sine(180.0, rate, i % period, 0.8) * (-t / 0.04).exp();
        hit + sine(523.0, rate, i, 0.05)
    }

    fn run(rate: u32, controls: TransientControls, frames: usize) -> Vec<f32> {
        let mut device = Transient::new(rate);
        (0..frames)
            .map(|i| device.process(mono(hits(rate, i)), &controls)[0])
            .collect()
    }

    #[test]
    fn neutral_controls_return_the_input_bit_exact() {
        for rate in RATES {
            let mut device = Transient::new(rate);
            let mut noise = Noise::new(7);
            for i in 0..rate as usize {
                let frame = [hits(rate, i), noise.next() * 0.5];
                assert_eq!(device.process(frame, &TransientControls::default()), frame);
            }
        }
    }

    #[test]
    fn components_always_sum_to_the_input() {
        // With both components at the same gain the split is invisible:
        // the output is exactly that gain times the input.
        let rate = 48_000;
        for amount in [-1.0, -0.4, 0.3, 1.0] {
            let c = TransientControls {
                attack: amount,
                sustain: amount,
            };
            let mut device = Transient::new(rate);
            let g = component_gain(amount);
            for i in 0..rate as usize {
                let x = hits(rate, i);
                let y = device.process(mono(x), &c)[0];
                assert!((y - x * g).abs() <= 1e-6 * g.max(1.0), "{amount} {i}");
            }
        }
    }

    #[test]
    fn attack_boost_raises_the_onset_and_leaves_the_steady_tail() {
        for rate in RATES {
            let frames = rate as usize * 2;
            let dry = run(rate, TransientControls::default(), frames);
            let boost = run(
                rate,
                TransientControls {
                    attack: 1.0,
                    sustain: 0.0,
                },
                frames,
            );
            let period = rate as usize / 4;
            // Last full hit: onset = first 5 ms, tail = 150..240 ms.
            let start = period * 7;
            let onset = start..start + rate as usize / 200;
            let tail = start + rate as usize * 15 / 100..start + rate as usize * 24 / 100;
            let onset_gain = db(rms(&boost[onset.clone()])) - db(rms(&dry[onset]));
            let tail_gain = db(rms(&boost[tail.clone()])) - db(rms(&dry[tail]));
            assert!(onset_gain > 6.0, "{rate}: onset only +{onset_gain} dB");
            assert!(tail_gain.abs() < 0.5, "{rate}: tail moved {tail_gain} dB");
            // Cut removes onset energy instead.
            let cut = run(
                rate,
                TransientControls {
                    attack: -1.0,
                    sustain: 0.0,
                },
                frames,
            );
            let onset = start..start + rate as usize / 200;
            let cut_gain = db(rms(&cut[onset.clone()])) - db(rms(&dry[onset]));
            assert!(cut_gain < -6.0, "{rate}: cut only {cut_gain} dB");
        }
    }

    #[test]
    fn sustain_changes_the_tail_independently_of_the_onset() {
        let rate = 48_000;
        let frames = rate as usize * 2;
        let dry = run(rate, TransientControls::default(), frames);
        let longer = run(
            rate,
            TransientControls {
                attack: 0.0,
                sustain: 0.5,
            },
            frames,
        );
        let period = rate as usize / 4;
        let start = period * 7;
        let tail = start + rate as usize * 15 / 100..start + rate as usize * 24 / 100;
        let tail_gain = db(rms(&longer[tail.clone()])) - db(rms(&dry[tail]));
        assert!((tail_gain - 6.0).abs() < 0.5, "tail {tail_gain}");
        // The first millisecond of the onset is mostly transient weight, so
        // a sustain change moves it far less than the tail.
        let onset = start + rate as usize / 2000..start + rate as usize / 1000;
        let onset_gain = db(rms(&longer[onset.clone()])) - db(rms(&dry[onset]));
        assert!(onset_gain < 3.0, "onset {onset_gain}");
    }

    #[test]
    fn steady_material_settles_to_zero_transient_weight() {
        for rate in RATES {
            let mut device = Transient::new(rate);
            let c = TransientControls {
                attack: 1.0,
                sustain: 0.0,
            };
            for i in 0..rate as usize / 2 {
                device.process(mono(sine(220.0, rate, i, 0.5)), &c);
            }
            assert!(device.weight() < 0.01, "{rate}: {}", device.weight());
        }
    }

    #[test]
    fn stereo_is_linked_one_gain_for_both_channels() {
        let rate = 44_100;
        let mut device = Transient::new(rate);
        let c = TransientControls {
            attack: 0.8,
            sustain: -0.3,
        };
        for i in 0..rate as usize {
            let left = hits(rate, i);
            let right = 0.25;
            let y = device.process([left, right], &c);
            let g = y[1] / right;
            if left.abs() > 1e-3 {
                assert!((y[0] / left - g).abs() < 1e-4, "{i}");
            }
        }
    }

    #[test]
    fn silence_extremes_and_bad_values_stay_finite() {
        let rate = 96_000;
        let mut device = Transient::new(rate);
        let c = TransientControls {
            attack: f32::INFINITY,
            sustain: f32::NAN,
        };
        let silent: Vec<Frame> = (0..rate as usize)
            .map(|_| device.process([0.0; 2], &c))
            .collect();
        assert!(silent.iter().all(|f| *f == [0.0; 2]));
        let mut noise = Noise::new(3);
        let mut out = Vec::new();
        for i in 0..rate as usize {
            let x = if i == 500 { f32::NAN } else { noise.next() };
            out.push(device.process(
                [x, -x],
                &TransientControls {
                    attack: 1.0,
                    sustain: 1.0,
                },
            ));
        }
        let finite: Vec<Frame> = out.iter().copied().filter(|f| f[0].is_finite()).collect();
        assert_eq!(finite.len(), rate as usize - 1);
        assert!(finite.iter().all(|f| f[0].abs() <= 4.0 + 1e-3));
        assert!(all_finite(&finite));
    }

    #[test]
    fn reset_matches_a_fresh_instance() {
        let rate = 48_000;
        let c = TransientControls {
            attack: 0.7,
            sustain: -0.5,
        };
        let mut used = Transient::new(rate);
        for i in 0..20_000 {
            used.process(mono(hits(rate, i)), &c);
        }
        used.reset();
        let mut fresh = Transient::new(rate);
        for i in 0..20_000 {
            let frame = mono(hits(rate, i));
            assert_eq!(used.process(frame, &c), fresh.process(frame, &c));
        }
    }
}
