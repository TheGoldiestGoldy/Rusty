// SPDX-License-Identifier: GPL-3.0-or-later
//! GATE: threshold, range, attack, hold, release, hysteresis, mix and a
//! fixed 0-5 ms lookahead (contract section 2.1).
//!
//! The detector reads the undelayed input (or the external key level from
//! `KeyPath::condition`); the audio, dry and wet alike, runs through a
//! delay line of `latency()` frames fixed at construction, so the gain
//! opens before a transient arrives and mix never changes the latency.

use super::common::{
    Ballistic, Frame, PeakHold, db_to_amp, finite_or, frames_for_ms, level_db, linked_peak,
};

/// Longest lookahead the device offers.
pub const MAX_LOOKAHEAD_MS: f32 = 5.0;
/// Shortest release: keeps the one-pole release under the -60 dBFS
/// per-sample step at 44.1 kHz and above (contract 2.1).
pub const MIN_RELEASE_MS: f32 = 25.0;
/// Largest per-sample fall of the gain (-60 dB of full scale).
pub const MAX_FALL_PER_SAMPLE: f32 = 0.001;
/// Range at or below which a closed gate mutes completely.
pub const MUTE_RANGE_DB: f32 = -80.0;

/// Per-sample control values, already smoothed by the caller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GateControls {
    /// Open threshold, dBFS, -80..=0.
    pub threshold_db: f32,
    /// Closed-gate gain, dB, -80..=0 (-80 mutes).
    pub range_db: f32,
    /// ms, 0.05..=100.
    pub attack_ms: f32,
    /// ms, 0..=500.
    pub hold_ms: f32,
    /// ms, 25..=2000.
    pub release_ms: f32,
    /// Close threshold sits this far below the open threshold, dB, 0..=20.
    pub hysteresis_db: f32,
    /// 0 = delayed dry, 1 = fully gated.
    pub mix: f32,
}

impl Default for GateControls {
    fn default() -> Self {
        Self {
            threshold_db: -40.0,
            range_db: MUTE_RANGE_DB,
            attack_ms: 0.5,
            hold_ms: 20.0,
            release_ms: 150.0,
            hysteresis_db: 4.0,
            mix: 1.0,
        }
    }
}

impl GateControls {
    /// Clamp every control to the device range; non-finite values fall
    /// back to the defaults.
    pub fn sanitized(self) -> Self {
        let d = Self::default();
        Self {
            threshold_db: finite_or(self.threshold_db, d.threshold_db).clamp(-80.0, 0.0),
            range_db: finite_or(self.range_db, d.range_db).clamp(MUTE_RANGE_DB, 0.0),
            attack_ms: finite_or(self.attack_ms, d.attack_ms).clamp(0.05, 100.0),
            hold_ms: finite_or(self.hold_ms, d.hold_ms).clamp(0.0, 500.0),
            release_ms: finite_or(self.release_ms, d.release_ms).clamp(MIN_RELEASE_MS, 2000.0),
            hysteresis_db: finite_or(self.hysteresis_db, d.hysteresis_db).clamp(0.0, 20.0),
            mix: finite_or(self.mix, d.mix).clamp(0.0, 1.0),
        }
    }
}

/// Lookahead in frames for `ms` at `rate` (same rounding as LIMITER).
pub fn lookahead_frames(ms: f32, rate: u32) -> usize {
    frames_for_ms(finite_or(ms, 0.0).clamp(0.0, MAX_LOOKAHEAD_MS), rate) as usize
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateState {
    Closed,
    Open,
    Hold,
}

#[derive(Debug)]
pub struct Gate {
    rate: u32,
    line: Vec<Frame>,
    pos: usize,
    detector: PeakHold,
    state: GateState,
    hold_left: u32,
    hold_ms: f32,
    hold_frames: u32,
    gain: f32,
    attack: Ballistic,
    release: Ballistic,
    /// Lowest gain applied since the meter last read it.
    min_gain: f32,
}

impl Gate {
    /// Allocates the lookahead line. Call off the audio thread.
    pub fn new(rate: u32, lookahead_ms: f32) -> Self {
        let controls = GateControls::default();
        Self {
            rate,
            line: vec![[0.0; 2]; lookahead_frames(lookahead_ms, rate)],
            pos: 0,
            detector: PeakHold::new(rate),
            state: GateState::Closed,
            hold_left: 0,
            hold_ms: controls.hold_ms,
            hold_frames: frames_for_ms(controls.hold_ms, rate),
            gain: 0.0,
            attack: Ballistic::new(controls.attack_ms, rate),
            release: Ballistic::new(controls.release_ms, rate),
            min_gain: 1.0,
        }
    }

    /// Fixed intrinsic delay in frames; PDC compensates it.
    pub fn latency(&self) -> usize {
        self.line.len()
    }

    pub fn state(&self) -> GateState {
        self.state
    }

    pub fn gain(&self) -> f32 {
        self.gain
    }

    /// Self-keyed: the detector follows this track's undelayed input.
    #[inline]
    pub fn process(&mut self, frame: Frame, controls: &GateControls) -> Frame {
        let level = self.detector.next(linked_peak(frame));
        self.run(frame, level, controls)
    }

    /// Externally keyed: `key_level` is the held, linear level the shared
    /// KEY path (`KeyPath::condition`) produced for this frame.
    #[inline]
    pub fn process_keyed(
        &mut self,
        frame: Frame,
        key_level: f32,
        controls: &GateControls,
    ) -> Frame {
        let level = if key_level.is_finite() {
            key_level.abs()
        } else {
            0.0
        };
        self.run(frame, level, controls)
    }

    #[inline]
    fn run(&mut self, frame: Frame, level: f32, controls: &GateControls) -> Frame {
        let c = controls.sanitized();
        if c.hold_ms != self.hold_ms {
            self.hold_ms = c.hold_ms;
            self.hold_frames = frames_for_ms(c.hold_ms, self.rate);
        }
        let det_db = level_db(level);
        self.state = match self.state {
            GateState::Closed if det_db >= c.threshold_db => GateState::Open,
            GateState::Open if det_db < c.threshold_db - c.hysteresis_db => {
                self.hold_left = self.hold_frames;
                if self.hold_left == 0 {
                    GateState::Closed
                } else {
                    GateState::Hold
                }
            }
            GateState::Hold if det_db >= c.threshold_db => GateState::Open,
            GateState::Hold => {
                self.hold_left = self.hold_left.saturating_sub(1);
                if self.hold_left == 0 {
                    GateState::Closed
                } else {
                    GateState::Hold
                }
            }
            state => state,
        };
        let floor = if c.range_db <= MUTE_RANGE_DB {
            0.0
        } else {
            db_to_amp(c.range_db)
        };
        let target = if self.state == GateState::Closed {
            floor
        } else {
            1.0
        };
        if target > self.gain {
            let a = self.attack.get(c.attack_ms, self.rate);
            self.gain = target + (self.gain - target) * a;
        } else {
            let r = self.release.get(c.release_ms, self.rate);
            let next = target + (self.gain - target) * r;
            self.gain = next.max(self.gain - MAX_FALL_PER_SAMPLE);
        }
        if (self.gain - target).abs() < 1e-7 {
            self.gain = target;
        }
        self.min_gain = self.min_gain.min(self.gain);

        let delayed = if self.line.is_empty() {
            frame
        } else {
            let out = self.line[self.pos];
            self.line[self.pos] = frame;
            self.pos += 1;
            if self.pos == self.line.len() {
                self.pos = 0;
            }
            out
        };
        let g = 1.0 - c.mix + c.mix * self.gain;
        [delayed[0] * g, delayed[1] * g]
    }

    /// Attenuation in positive dB at the deepest point since the last read.
    pub fn take_reduction_db(&mut self) -> f32 {
        let db = -level_db(self.min_gain).min(0.0);
        self.min_gain = self.gain;
        db
    }

    /// Continue `other`'s state after a graph rebuild without allocating
    /// (the engine's `copy_state_from` pattern). Returns `false`, copying
    /// nothing, when the lookahead lines differ in length: a changed
    /// lookahead is a new latency, so the new unit starts fresh.
    pub fn copy_state_from(&mut self, other: &Self) -> bool {
        if self.line.len() != other.line.len() || self.rate != other.rate {
            return false;
        }
        self.line.copy_from_slice(&other.line);
        self.pos = other.pos;
        self.detector = other.detector;
        self.state = other.state;
        self.hold_left = other.hold_left;
        self.hold_ms = other.hold_ms;
        self.hold_frames = other.hold_frames;
        self.gain = other.gain;
        self.attack = other.attack;
        self.release = other.release;
        self.min_gain = other.min_gain;
        true
    }

    pub fn reset(&mut self) {
        self.line.fill([0.0; 2]);
        self.pos = 0;
        self.detector.reset();
        self.state = GateState::Closed;
        self.hold_left = 0;
        self.gain = 0.0;
        self.min_gain = 1.0;
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{RATES, all_finite, max_step, mono, sine};
    use super::*;

    fn controls() -> GateControls {
        GateControls {
            threshold_db: -30.0,
            hysteresis_db: 4.0,
            hold_ms: 10.0,
            ..GateControls::default()
        }
    }

    /// Run the release-click stimulus and return the output after key-off
    /// plus the gate's final gain.
    fn closing_transition(rate: u32, release_ms: f32, instant: bool) -> (Vec<f32>, f32) {
        let mut gate = Gate::new(rate, 0.0);
        let c = GateControls {
            release_ms,
            ..controls()
        };
        let key_on = (0.1 * rate as f32) as usize;
        let mut key = PeakHold::new(rate);
        let mut out = Vec::new();
        for i in 0..key_on + 3 * rate as usize {
            let key_sample = if i < key_on {
                sine(1000.0, rate, i, 0.5)
            } else {
                0.0
            };
            let level = key.next(key_sample.abs());
            let y = gate.process_keyed(mono(1.0), level, &c);
            if instant && gate.state() == GateState::Closed {
                gate.gain = 0.0;
            }
            if i + 1 >= key_on {
                out.push(y[0]);
            }
        }
        (out, gate.gain())
    }

    #[test]
    fn gate_key_release_no_step_above_minus_60_db() {
        let limit = 10_f32.powf(-60.0 / 20.0);
        for rate in RATES {
            for release_ms in [MIN_RELEASE_MS, 150.0] {
                let (out, final_gain) = closing_transition(rate, release_ms, false);
                let step = max_step(&out);
                assert!(
                    step <= limit,
                    "{rate} Hz, release {release_ms} ms: step {step} > {limit}"
                );
                assert_eq!(
                    final_gain, 0.0,
                    "{rate} Hz release {release_ms}: not closed"
                );
                assert!(out[0] > 0.99, "gate was not open at key-off");
            }
            // The measurement discriminates: an instant close fails it.
            let (out, _) = closing_transition(rate, MIN_RELEASE_MS, true);
            assert!(max_step(&out) > 0.5);
        }
    }

    #[test]
    fn hysteresis_keeps_a_level_between_the_thresholds_in_its_state() {
        let rate = 48_000;
        let c = GateControls {
            threshold_db: -20.0,
            hysteresis_db: 6.0,
            hold_ms: 0.0,
            ..GateControls::default()
        };
        let between = db_to_amp(-23.0);
        // Closed gate stays closed at -23 dB.
        let mut gate = Gate::new(rate, 0.0);
        for _ in 0..4800 {
            gate.process_keyed(mono(0.1), between, &c);
        }
        assert_eq!(gate.state(), GateState::Closed);
        // Opened by -19 dB, the gate stays open at -23 dB...
        gate.process_keyed(mono(0.1), db_to_amp(-19.0), &c);
        assert_eq!(gate.state(), GateState::Open);
        for _ in 0..4800 {
            gate.process_keyed(mono(0.1), between, &c);
        }
        assert_eq!(gate.state(), GateState::Open);
        // ...and closes just below -26 dB (threshold - hysteresis).
        gate.process_keyed(mono(0.1), db_to_amp(-25.9), &c);
        assert_eq!(gate.state(), GateState::Open);
        gate.process_keyed(mono(0.1), db_to_amp(-26.1), &c);
        assert_eq!(gate.state(), GateState::Closed);
    }

    #[test]
    fn hold_keeps_the_gate_open_for_exactly_the_hold_frames() {
        for rate in RATES {
            let c = GateControls {
                threshold_db: -20.0,
                hold_ms: 10.0,
                ..GateControls::default()
            };
            let hold = frames_for_ms(10.0, rate) as usize;
            let mut gate = Gate::new(rate, 0.0);
            gate.process_keyed(mono(0.0), 1.0, &c);
            let mut open_frames = 0;
            for _ in 0..hold * 2 {
                gate.process_keyed(mono(0.0), 0.0, &c);
                if gate.state() != GateState::Closed {
                    open_frames += 1;
                }
            }
            assert_eq!(open_frames, hold, "{rate}");
            // A key inside the hold re-opens without closing.
            let mut gate = Gate::new(rate, 0.0);
            gate.process_keyed(mono(0.0), 1.0, &c);
            for _ in 0..hold / 2 {
                gate.process_keyed(mono(0.0), 0.0, &c);
            }
            gate.process_keyed(mono(0.0), 1.0, &c);
            assert_eq!(gate.state(), GateState::Open);
        }
    }

    #[test]
    fn keyed_gate_opens_and_closes_with_the_key_not_the_input() {
        let rate = 48_000;
        let c = GateControls {
            threshold_db: -20.0,
            release_ms: MIN_RELEASE_MS,
            ..controls()
        };
        let mut gate = Gate::new(rate, 0.0);
        let pad = |i: usize| sine(220.0, rate, i, 0.25);
        let mut key = PeakHold::new(rate);
        let mut open_rms = 0.0_f64;
        let mut closed_rms = 0.0_f64;
        let beat = rate as usize / 4;
        for i in 0..rate as usize * 2 {
            // Key bursts on the first 50 ms of every quarter second.
            let k = if i % beat < rate as usize / 20 {
                sine(60.0, rate, i, 0.8)
            } else {
                0.0
            };
            let y = gate.process_keyed(mono(pad(i)), key.next(k.abs()), &c);
            let phase = i % beat;
            if (rate as usize / 100..rate as usize / 25).contains(&phase) {
                open_rms += f64::from(y[0] * y[0]);
            } else if phase > beat - rate as usize / 50 {
                closed_rms += f64::from(y[0] * y[0]);
            }
        }
        assert!(
            open_rms > 100.0 * closed_rms.max(1e-12),
            "{open_rms} {closed_rms}"
        );
        // The pad alone (-12 dB, above threshold) would hold a self-keyed
        // gate open: the key, not the input, decides.
        let mut self_keyed = Gate::new(rate, 0.0);
        for i in 0..rate as usize {
            self_keyed.process(mono(pad(i)), &c);
        }
        assert_eq!(self_keyed.state(), GateState::Open);
    }

    #[test]
    fn lookahead_delays_an_impulse_by_the_reported_latency_with_any_mix() {
        for rate in RATES {
            for ms in [0.0, 1.0, 2.5, 5.0] {
                for mix in [0.0, 0.5, 1.0] {
                    let mut gate = Gate::new(rate, ms);
                    let latency = gate.latency();
                    assert_eq!(latency, (ms * rate as f32 / 1000.0).round() as usize);
                    let c = GateControls {
                        threshold_db: -60.0,
                        attack_ms: 0.05,
                        mix,
                        ..GateControls::default()
                    };
                    let mut peak = (0, 0.0_f32);
                    for i in 0..latency + 64 {
                        let x = if i == 0 { 1.0 } else { 0.0 };
                        let y = gate.process(mono(x), &c)[0];
                        if y.abs() > peak.1 {
                            peak = (i, y.abs());
                        }
                    }
                    assert_eq!(peak.0, latency, "{rate} {ms} ms mix {mix}");
                    if ms > 0.0 {
                        // The gate opened before the impulse arrived.
                        assert!(peak.1 > 0.99, "{rate} {ms} {mix}: {}", peak.1);
                    }
                }
            }
        }
    }

    #[test]
    fn mix_zero_is_the_delayed_dry_signal_exactly() {
        let rate = 44_100;
        let mut gate = Gate::new(rate, 2.0);
        let latency = gate.latency();
        let c = GateControls {
            mix: 0.0,
            ..controls()
        };
        let input: Vec<f32> = (0..4096).map(|i| sine(440.0, rate, i, 0.3)).collect();
        for (i, &x) in input.iter().enumerate() {
            let y = gate.process([x, -x], &c);
            let expect = if i >= latency {
                input[i - latency]
            } else {
                0.0
            };
            assert_eq!(y, [expect, -expect]);
        }
    }

    #[test]
    fn range_sets_the_closed_gain_and_minus_80_mutes() {
        let rate = 48_000;
        for (range, expect) in [
            (-80.0, 0.0),
            (-20.0, 0.1),
            (-6.0, db_to_amp(-6.0)),
            (0.0, 1.0),
        ] {
            let mut gate = Gate::new(rate, 0.0);
            let c = GateControls {
                range_db: range,
                ..controls()
            };
            let mut y = [0.0; 2];
            for _ in 0..rate {
                y = gate.process(mono(0.001), &c);
            }
            assert!((y[0] / 0.001 - expect).abs() < 1e-4, "{range}: {}", y[0]);
        }
    }

    #[test]
    fn extreme_and_invalid_controls_stay_finite_and_bounded() {
        let rate = 96_000;
        let mut gate = Gate::new(rate, 5.0);
        let bad = GateControls {
            threshold_db: f32::NAN,
            range_db: f32::INFINITY,
            attack_ms: -5.0,
            hold_ms: f32::NAN,
            release_ms: 0.0,
            hysteresis_db: 1e9,
            mix: 7.0,
        };
        let mut out = Vec::new();
        for i in 0..rate as usize {
            let x = if i % 1000 == 3 {
                f32::NAN
            } else {
                sine(97.0, rate, i, 2.0)
            };
            let y = gate.process(mono(x), &bad);
            if y[0].is_finite() {
                assert!(y[0].abs() <= 2.0);
            }
            out.push(y);
        }
        // Non-finite samples pass through only at their own (delayed) frame.
        let bad_frames = out.iter().filter(|y| !y[0].is_finite()).count();
        assert_eq!(bad_frames, rate as usize / 1000);
        let silence: Vec<Frame> = (0..2048).map(|_| gate.process([0.0; 2], &bad)).collect();
        assert!(all_finite(&silence));
    }

    #[test]
    fn copied_state_continues_the_stream_exactly_and_refuses_a_new_latency() {
        let rate = 48_000;
        let c = controls();
        let signal = |i: usize| [sine(150.0, rate, i, 0.4), sine(151.0, rate, i, 0.4)];
        let mut old = Gate::new(rate, 2.0);
        let mut reference = Gate::new(rate, 2.0);
        for i in 0..7000 {
            old.process(signal(i), &c);
            reference.process(signal(i), &c);
        }
        let mut swapped = Gate::new(rate, 2.0);
        assert!(swapped.copy_state_from(&old));
        for i in 7000..20_000 {
            assert_eq!(
                swapped.process(signal(i), &c),
                reference.process(signal(i), &c)
            );
        }
        let mut longer = Gate::new(rate, 4.0);
        assert!(!longer.copy_state_from(&old));
        assert_eq!(longer.gain(), 0.0);
    }

    #[test]
    fn reset_matches_a_fresh_instance_and_instances_do_not_share_state() {
        let rate = 48_000;
        let c = controls();
        let signal = |i: usize| [sine(330.0, rate, i, 0.5), sine(331.0, rate, i, 0.2)];
        let mut used = Gate::new(rate, 3.0);
        let mut other = Gate::new(rate, 3.0);
        for i in 0..10_000 {
            used.process(signal(i), &c);
            other.process([1.0, 1.0], &c);
        }
        used.reset();
        let mut fresh = Gate::new(rate, 3.0);
        for i in 0..10_000 {
            assert_eq!(used.process(signal(i), &c), fresh.process(signal(i), &c));
        }
    }
}
