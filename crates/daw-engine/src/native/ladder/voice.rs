// SPDX-License-Identifier: GPL-3.0-or-later
//! Sample-clock adaptation of rusted-moog's oscillator, noise, envelopes and ladder.
//! Copyright (c) 2026 gpasquero. See ../LICENSE-rusted-moog.txt.
use super::{Patch, QUIET_TAIL};
use std::f32::consts::{PI, TAU};
use std::sync::OnceLock;

const N: usize = 2048;
#[derive(Debug)]
pub(super) struct Tables([Vec<f32>; 4]);
impl Tables {
    // Resolve the shared table on the graph builder, never inside render.
    pub(super) fn get() -> &'static Self {
        // Shared, because the engine process has its own copy of the static.
        static TABLES: OnceLock<Box<Tables>> = OnceLock::new();
        TABLES.get_or_init(|| crate::process::shared(|| Box::new(Self::compute())))
    }

    fn compute() -> Self {
        let mut waves = std::array::from_fn(|_| Vec::with_capacity(N));
        for i in 0..N {
            let phase = TAU * (i as f32 / N as f32);
            let (mut saw, mut square, mut triangle) = (0., 0., 0.);
            for k in 1..64 {
                let h = (phase * k as f32).sin() / k as f32;
                saw += if k % 2 == 1 { h } else { -h };
                if k % 2 == 1 {
                    square += h;
                    triangle += (if k % 4 == 1 { h } else { -h }) / k as f32;
                }
            }
            waves[0].push(phase.sin());
            waves[1].push(saw * (2. / PI));
            waves[2].push(square * (4. / PI));
            waves[3].push(triangle * (8. / (PI * PI)));
        }
        Tables(waves)
    }

    fn read(&self, w: usize, phase: f32) -> f32 {
        let at = phase * N as f32;
        let i = at as usize % N;
        let a = self.0[w][i];
        a + (self.0[w][(i + 1) % N] - a) * at.fract()
    }
}
#[derive(Default, Debug, Clone, Copy, PartialEq)]
enum Stage {
    #[default]
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}
#[derive(Default, Debug, Clone, Copy)]
struct Env {
    stage: Stage,
    level: f32,
}
impl Env {
    fn sample(&mut self, [a, d, s, r]: [f32; 4]) -> f32 {
        match self.stage {
            Stage::Idle => return 0.,
            Stage::Attack => {
                self.level = (self.level + a).min(1.);
                if self.level >= 1. {
                    self.stage = Stage::Decay
                }
            }
            Stage::Decay => {
                self.level = (self.level - d).max(s);
                if self.level <= s {
                    self.stage = Stage::Sustain
                }
            }
            Stage::Sustain => self.level = s,
            Stage::Release => {
                self.level *= r;
                if self.level < 1e-5 {
                    *self = Self::default();
                }
            }
        }
        self.level
    }
}
#[derive(Debug, Default, Clone, Copy)]
struct Filter([f32; 4]);
impl Filter {
    fn tick(&mut self, input: f32, normalized: f32, resonance: f32) -> f32 {
        // Keep the four coupled poles intact until the whole tail is quiet.
        if input == 0.0 && self.0.iter().all(|state| state.abs() < QUIET_TAIL) {
            self.0 = [0.0; 4];
            return 0.0;
        }
        let g = (PI * normalized.min(0.49)).tan();
        let a = g / (1. + g);
        let b = 1. - a;
        let [s0, s1, s2, s3] = self.0;
        // Solve the four simultaneous one-poles: y = a^4*u + b*sum.
        // The upstream feedback omits b, which makes the loop unstable at high cutoff.
        let feedback = b * (((s0 * a + s1) * a + s2) * a + s3);
        let r = resonance * 3.98;
        let mut x = (input - r * feedback) / (1. + r * a * a * a * a);
        for state in &mut self.0 {
            let v = (x - *state) * a;
            x = *state + v;
            // Bound stored energy across discontinuous switches in automation.
            *state = (x + v).clamp(-32., 32.);
        }
        x
    }
}

pub(super) fn random(seed: &mut u32) -> u32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    *seed
}
#[derive(Default, Debug, Clone, Copy)]
pub(super) struct Voice {
    pub(super) note: u8,
    pub(super) age: u64,
    pub(super) cutoff: f32,
    last: f32,
    previous: f32,
    fade: f32,
    velocity: f32,
    phase: [f32; 3],
    target: f32,
    freq: f32,
    lfo: f32,
    amp: Env,
    sweep: Env,
    filter: Filter,
    seed: u32,
    pink: [f32; 7],
}
impl Voice {
    pub(super) fn active(&self) -> bool {
        self.amp.stage != Stage::Idle
    }
    pub(super) fn gated(&self) -> bool {
        self.active() && self.amp.stage != Stage::Release
    }
    pub(super) fn start(
        &mut self,
        note: u8,
        velocity: u8,
        age: u64,
        from: Option<f32>,
        sync: bool,
    ) {
        let freq = 440. * ((note as f32 - 69.) / 12.).exp2();
        let phase = if sync { 0. } else { self.lfo };
        *self = Self {
            note,
            age,
            previous: self.last,
            last: self.last,
            fade: if self.active() { 1. } else { 0. },
            velocity: velocity as f32 / 127.,
            target: freq,
            freq: from.unwrap_or(freq),
            lfo: phase,
            // Decorrelate unison retriggers but reproduce every offline render.
            seed: ((age as u32).wrapping_mul(0x9e37_79b9)
                ^ u32::from(note).wrapping_mul(0x85eb_ca6b))
            .max(1),
            ..Self::default()
        };
        self.amp.stage = Stage::Attack;
        self.sweep.stage = Stage::Attack;
    }
    pub(super) fn release(&mut self) {
        if self.gated() {
            self.amp.stage = Stage::Release;
            self.sweep.stage = Stage::Release;
        }
    }
    fn noise(&mut self, pink: bool) -> f32 {
        let w = (random(&mut self.seed) >> 8) as f32 / 8_388_608. - 1.;
        if !pink {
            return w;
        }
        // Paul Kellett's pink noise approximation.
        let b = &mut self.pink;
        b[0] = 0.99886 * b[0] + w * 0.0555179;
        b[1] = 0.99332 * b[1] + w * 0.0750759;
        b[2] = 0.969 * b[2] + w * 0.153852;
        b[3] = 0.8665 * b[3] + w * 0.3104856;
        b[4] = 0.55 * b[4] + w * 0.5329522;
        b[5] = -0.7616 * b[5] - w * 0.016898;
        let out = (b.iter().sum::<f32>() + w * 0.5362) * 0.11;
        b[6] = w * 0.115926;
        out
    }
    pub(super) fn sample(&mut self, p: &Patch, t: &Tables, bend: f32, wheel: f32) -> f32 {
        if !self.active() {
            return 0.;
        }
        let amp = self.amp.sample(p.amp);
        let sweep = self.sweep.sample(p.sweep);
        let depth = (p.depth + wheel).min(1.);
        let lfo = if depth > 0. {
            let wave = match p.shape {
                0 => (self.lfo * TAU).sin(),
                1 => 2. * self.lfo - 1.,
                2 => {
                    if self.lfo < 0.5 {
                        1.
                    } else {
                        -1.
                    }
                }
                _ => 4. * (self.lfo - 0.5).abs() - 1.,
            };
            wave * depth
        } else {
            0.
        };
        self.lfo = (self.lfo + p.inc).fract();
        self.freq += (self.target - self.freq) * p.glide_coeff;
        let pitch = if p.dest == 1 { lfo.exp2() } else { 1. };
        let step = self.freq * p.inv_rate * bend * pitch;
        let mut mix = 0.;
        for (phase, osc) in self.phase.iter_mut().zip(&p.oscs) {
            if osc.level > 0. {
                mix += t.read(osc.wave, *phase) * osc.level;
                *phase = (*phase + step * osc.ratio).fract();
            }
        }
        if p.noise > 0. {
            mix += self.noise(p.pink) * p.noise;
        }
        // Preserve the upstream tracking behaviour: change modulation depth only.
        let base = p.cutoff + (self.target - 440.) * p.tracking;
        let offset = (sweep * p.contour / 12.).exp2() - 1.
            + if p.dest == 0 && lfo != 0. {
                (lfo / 6.).exp2() - 1.
            } else {
                0.
            };
        let fc = (p.cutoff + base * offset).max(20.);
        self.cutoff = fc.min(0.49 / p.inv_rate);
        let y = self.filter.tick(mix, fc * p.inv_rate, p.resonance);
        let tremolo = if p.dest == 2 { 1. + lfo * 0.5 } else { 1. };
        let current = y * amp * tremolo * self.velocity;
        // A 1 ms handoff avoids hard steps on retrigger and voice stealing.
        self.last = current + (self.previous - current) * self.fade;
        self.fade = (self.fade - 1000. * p.inv_rate).max(0.);
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ladder_feedback_is_finite_and_decays() {
        for rate in [8000., 44100., 48000., 96000.] {
            for cutoff in [200., 1200., 5000., 10000., 16000., 20000.] {
                for r in [0.42, 0.8, 1.] {
                    let mut f = Filter::default();
                    let mut peak = 0_f32;
                    let mut tail = 0_f32;
                    for i in 0..rate as usize {
                        let y = f.tick(if i == 0 { 1. } else { 0. }, cutoff / rate, r);
                        assert!(y.is_finite());
                        peak = peak.max(y.abs());
                        if i > rate as usize * 9 / 10 {
                            tail = tail.max(y.abs());
                        }
                    }
                    assert!(
                        peak <= 1. && tail < peak * 0.6,
                        "{rate} {cutoff} {r} {peak} {tail}"
                    );
                }
            }
        }
    }

    #[test]
    fn ladder_filter_tail_reaches_silence_before_the_next_transient() {
        let cutoff = 200.0 / 48_000.0;
        let resonance = 0.8;
        let mut filter = Filter::default();
        filter.tick(1.0, cutoff, resonance);
        for _ in 0..240_000 {
            filter.tick(0.0, cutoff, resonance);
        }
        assert_eq!(filter.tick(0.0, cutoff, resonance), 0.0);
        let mut fresh = Filter::default();
        for sample in 0..64 {
            let input = if sample == 0 { 0.25 } else { 0.0 };
            assert_eq!(
                filter.tick(input, cutoff, resonance),
                fresh.tick(input, cutoff, resonance)
            );
        }
    }

    #[test]
    fn ladder_lfo_keeps_time_at_zero_depth() {
        let mut values = [0.; super::super::MAX_NATIVE_PARAMS];
        values[33] = 0.5;
        let patch = Patch::new(48000., &values);
        let mut v = Voice::default();
        v.start(60, 100, 1, None, true);
        v.sample(&patch, Tables::get(), 1., 0.);
        v.start(62, 100, 2, None, false);
        assert_eq!(v.lfo, patch.inc);
    }

    #[test]
    fn ladder_noise_varies_by_trigger_and_is_repeatable() {
        let noise = |note, age| {
            let mut v = Voice::default();
            v.start(note, 100, age, None, false);
            v.noise(false)
        };
        assert_ne!(noise(60, 1), noise(60, 2));
        assert_ne!(noise(60, 1), noise(61, 1));
        assert_eq!(noise(60, 1), noise(60, 1));
    }
}
