// SPDX-License-Identifier: GPL-3.0-or-later
use super::{ReverbControl, finite, flush, mix};
use crate::{StereoFrame, params::AutomatedLinear};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FdnVoice {
    #[default]
    Plate,
    Hall,
}

/// Orthonormal eight-way butterfly. Its Euclidean gain is one regardless of
/// line ordering; the line gains below are all strictly smaller than one.
fn diffuse(mut values: [f32; 8]) -> [f32; 8] {
    for half in [1, 2, 4] {
        for base in (0..8).step_by(2 * half) {
            for i in base..base + half {
                let left = values[i];
                let right = values[i + half];
                values[i] = left + right;
                values[i + half] = left - right;
            }
        }
    }
    values.map(|value| value * std::f32::consts::FRAC_1_SQRT_2 * 0.5)
}

/// Time-varying scattering step preserves sample plus state energy.
/// Averaging its output with the direct sample implements a passive
/// low-pass even while the user changes its cutoff.
#[inline]
fn allpass(sample: f32, state: &mut f32, a: f32, b: f32) -> f32 {
    let output = a * sample + b * *state;
    *state = flush(b * sample - a * *state);
    output
}

#[derive(Debug)]
struct Line {
    delay: Vec<f32>,
    at: usize,
    modulation_state: f32,
    damping_state: f32,
    delay_seconds: f32,
    gain: f32,
    sin: f32,
    cos: f32,
    step_sin: f32,
    step_cos: f32,
    phase: f32,
}

impl Line {
    fn new(rate: u32, milliseconds: f32, line: usize) -> Self {
        let n = ((milliseconds * rate as f32 / 1000.0).round() as usize).max(1);
        let phase = line as f32 * 2.3999631;
        let (sin, cos) = phase.sin_cos();
        let phase_step = std::f32::consts::TAU * (0.13 + line as f32 * 0.037) / rate as f32;
        let (step_sin, step_cos) = phase_step.sin_cos();
        Self {
            delay: vec![0.0; n],
            at: 0,
            modulation_state: 0.0,
            damping_state: 0.0,
            delay_seconds: n as f32 / rate as f32,
            gain: 0.0,
            sin,
            cos,
            step_sin,
            step_cos,
            phase,
        }
    }

    fn reset(&mut self) {
        self.delay.fill(0.0);
        self.at = 0;
        self.modulation_state = 0.0;
        self.damping_state = 0.0;
        (self.sin, self.cos) = self.phase.sin_cos();
    }

    fn read(&mut self, damping: [f32; 2]) -> f32 {
        let a = 0.45 + 0.33 * self.sin.clamp(-1.0, 1.0);
        let b = (1.0 - a * a).sqrt();
        let tap = allpass(self.delay[self.at], &mut self.modulation_state, a, b);
        (self.sin, self.cos) = (
            self.step_cos * self.sin + self.step_sin * self.cos,
            self.step_cos * self.cos - self.step_sin * self.sin,
        );
        let low = allpass(tap, &mut self.damping_state, damping[0], damping[1]);
        0.5 * (tap + low)
    }

    fn write(&mut self, value: f32) {
        self.delay[self.at] = flush(value);
        self.at += 1;
        if self.at == self.delay.len() {
            self.at = 0;
        }
    }

    fn copy_state_from(&mut self, other: &Self) {
        self.delay.copy_from_slice(&other.delay);
        self.at = other.at;
        self.modulation_state = other.modulation_state;
        self.damping_state = other.damping_state;
        self.sin = other.sin;
        self.cos = other.cos;
    }
}

#[derive(Debug)]
pub struct PlateHall {
    lines: [Line; 8],
    voice: FdnVoice,
    rate: u32,
    mix: AutomatedLinear,
    decay: AutomatedLinear,
    damping: AutomatedLinear,
    width: AutomatedLinear,
    coefficients: [f32; 2],
    last_decay: f32,
    last_damping: f32,
    update_countdown: u32,
}

impl PlateHall {
    pub fn new(voice: FdnVoice, rate: u32, mix: f32, decay: f32, damping: f32, width: f32) -> Self {
        let rate = rate.max(1);
        let timings = match voice {
            FdnVoice::Plate => [13.31, 16.09, 19.27, 21.67, 25.97, 30.23, 33.67, 37.09],
            FdnVoice::Hall => [29.71, 37.13, 41.53, 47.09, 53.59, 61.13, 67.97, 73.43],
        };
        Self {
            lines: std::array::from_fn(|i| Line::new(rate, timings[i], i)),
            voice,
            rate,
            mix: AutomatedLinear::new(finite(mix, 0.3).clamp(0.0, 1.0)),
            decay: AutomatedLinear::new(finite(decay, 1.3).clamp(0.2, 8.0)),
            damping: AutomatedLinear::new(finite(damping, 0.5).clamp(0.0, 1.0)),
            width: AutomatedLinear::new(finite(width, 1.0).clamp(0.0, 2.0)),
            coefficients: [1.0, 0.0],
            last_decay: 0.0,
            last_damping: -1.0,
            update_countdown: 0,
        }
    }

    pub fn reset(&mut self) {
        self.lines.iter_mut().for_each(Line::reset);
    }

    pub fn tail_frames(&self) -> u64 {
        // The slowest automation setting is 8 s to -60 dB. Bound export
        // through -120 dB, with one more line traversal.
        u64::from(self.rate) * 16
            + self
                .lines
                .iter()
                .map(|line| line.delay.len() as u64)
                .max()
                .unwrap_or(0)
    }

    pub fn copy_state_from(&mut self, other: &Self) -> bool {
        if self.rate != other.rate || self.voice != other.voice {
            return false;
        }
        for (line, previous) in self.lines.iter_mut().zip(&other.lines) {
            line.copy_state_from(previous);
        }
        self.mix.copy_manual_from(&other.mix);
        self.decay.copy_manual_from(&other.decay);
        self.damping.copy_manual_from(&other.damping);
        self.width.copy_manual_from(&other.width);
        self.update_countdown = 0;
        true
    }

    pub fn set_control(
        &mut self,
        control: ReverbControl,
        value: f32,
        frames: u32,
        automation: bool,
    ) {
        let (target, min, max) = match control {
            ReverbControl::Mix => (&mut self.mix, 0.0, 1.0),
            ReverbControl::Damping => (&mut self.damping, 0.0, 1.0),
            ReverbControl::Width => (&mut self.width, 0.0, 2.0),
            ReverbControl::Decay => (&mut self.decay, 0.2, 8.0),
            ReverbControl::Predelay => return,
        };
        let value = finite(value, min).clamp(min, max);
        if automation {
            target.automate(value, frames);
        } else {
            target.set_manual(value, frames);
        }
    }

    pub fn clear_automation(&mut self) {
        let glide = (self.rate / 100).max(1);
        self.mix.clear(glide);
        self.damping.clear(glide);
        self.width.clear(glide);
        self.decay.clear(glide);
    }

    fn update_coefficients(&mut self, decay: f32, damping: f32) {
        if self.last_decay != decay {
            self.last_decay = decay;
            for line in &mut self.lines {
                line.gain = 10.0_f32.powf(-3.0 * line.delay_seconds / decay);
            }
        }
        if self.last_damping != damping {
            self.last_damping = damping;
            let ceiling = (self.rate as f32 * 0.47).min(20_000.0);
            let cutoff = ceiling * (850.0_f32.min(ceiling) / ceiling).powf(damping);
            let warp = (std::f32::consts::PI * cutoff / self.rate as f32).tan();
            let a = ((warp - 1.0) / (warp + 1.0)).clamp(-0.9999, 0.9999);
            self.coefficients = [a, (1.0 - a * a).sqrt()];
        }
    }

    pub fn process(&mut self, input: StereoFrame) -> StereoFrame {
        const RIGHT: [f32; 8] = [1.0, -1.0, 1.0, -1.0, -1.0, 1.0, -1.0, 1.0];
        let decay = self.decay.next();
        let damping = self.damping.next();
        if self.update_countdown == 0 || (!self.decay.moving() && !self.damping.moving()) {
            self.update_coefficients(decay, damping);
            self.update_countdown = 32;
        }
        self.update_countdown -= 1;
        let delays: [f32; 8] = std::array::from_fn(|i| self.lines[i].read(self.coefficients));
        let feedback = diffuse(std::array::from_fn(|i| delays[i] * self.lines[i].gain));
        let level = std::f32::consts::FRAC_1_SQRT_2 * 0.5;
        let mut wet = StereoFrame::ZERO;
        for i in 0..8 {
            self.lines[i].write(feedback[i] + level * (input.left + RIGHT[i] * input.right));
            wet.left += level * delays[i];
            wet.right += level * RIGHT[i] * delays[i];
        }
        let mid = 0.5 * (wet.left + wet.right);
        let side = 0.5 * (wet.left - wet.right) * self.width.next();
        mix(
            input,
            StereoFrame {
                left: mid + side,
                right: mid - side,
            },
            self.mix.next(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_no_alloc::assert_no_alloc;

    #[test]
    fn plate_hall_fdn_tail_stable_across_rates() {
        for rate in [44_100, 48_000, 96_000] {
            for (voice, decay) in [(FdnVoice::Plate, 1.3), (FdnVoice::Hall, 2.4)] {
                let mut device = PlateHall::new(voice, rate, 1.0, decay, 0.5, 1.0);
                let mut early = 0.0_f64;
                let mut late = 0.0_f64;
                let mut stereo = 0.0_f64;
                let mut max = 0.0_f32;
                assert_no_alloc(|| {
                    for frame in 0..8 * rate {
                        let input = if frame == 0 {
                            StereoFrame {
                                left: 1.0,
                                right: 0.0,
                            }
                        } else {
                            StereoFrame::ZERO
                        };
                        let out = device.process(input);
                        assert!(out.left.is_finite() && out.right.is_finite());
                        let energy = f64::from(out.left).powi(2) + f64::from(out.right).powi(2);
                        if frame < rate / 4 {
                            early += energy;
                        }
                        if frame > rate * 6 {
                            late += energy;
                        }
                        stereo += f64::from(out.left - out.right).powi(2);
                        max = max.max(out.left.abs()).max(out.right.abs());
                    }
                });
                assert!(stereo > 0.01 && early > 0.01 && late < early * 1e-8);
                assert!(max < 1.0);
                device.set_control(ReverbControl::Mix, 0.0, 0, true);
                let dry = StereoFrame {
                    left: -0.75,
                    right: 0.2,
                };
                assert_eq!(device.process(dry), dry);
            }
        }
    }
    #[test]
    fn plate_hall_modulated_damping_stays_finite_and_flushes_the_quiet_tail() {
        let rate = 48_000;
        for voice in [FdnVoice::Plate, FdnVoice::Hall] {
            let mut effect = PlateHall::new(voice, rate, 1.0, 8.0, 0.1, 1.0);
            let mut seed = 0x1147_2ab1_u32;
            let mut peak = 0.0_f32;
            assert_no_alloc(|| {
                for frame in 0..(2 * rate) {
                    if frame % 127 == 0 {
                        let s = ((frame / 127) % 80) as f32 / 79.0;
                        effect.set_control(ReverbControl::Damping, s, 127, true);
                        effect.set_control(ReverbControl::Decay, 0.2 + 7.8 * s, 127, true);
                    }
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    let signal = (seed >> 8) as f32 / 8_388_608.0 - 1.0;
                    let wet = effect.process(StereoFrame {
                        left: signal,
                        right: -0.5 * signal,
                    });
                    assert!(wet.left.is_finite() && wet.right.is_finite());
                    peak = peak.max(wet.left.abs()).max(wet.right.abs());
                }
                effect.set_control(ReverbControl::Decay, 0.2, 0, true);
                for _ in 0..(4 * rate) {
                    effect.process(StereoFrame::ZERO);
                }
                let last = effect.process(StereoFrame::ZERO);
                assert!(last.left.abs() < 1e-14 && last.right.abs() < 1e-14);
                for line in &effect.lines {
                    assert!(
                        line.delay
                            .iter()
                            .all(|sample| *sample == 0.0 || sample.abs() >= 1e-20)
                    );
                    assert!(
                        !line.damping_state.is_subnormal() && !line.modulation_state.is_subnormal()
                    );
                }
            });
            assert!(peak > 0.05 && peak < 16.0, "{voice:?}: {peak}");
        }
    }
}
