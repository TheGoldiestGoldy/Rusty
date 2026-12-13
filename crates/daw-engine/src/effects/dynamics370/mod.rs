// SPDX-License-Identifier: GPL-3.0-or-later
//! Agent 370 dynamics kernels: GATE, TRANSIENT, GLUE, MULTIBAND and DE-ESS.
//!
//! Original, dependency-free DSP written for Rusty. The contract these
//! kernels implement is `docs/agent-reports/2026-12-13-370-dsp-contract.md`.
//!
//! Integration status: **kernel only**. Nothing in the engine references
//! this module yet; `effects.rs`, the parameter registry and the saved
//! model are owner-gated (contract section 5). The kernels take plain,
//! already-smoothed per-sample control values so the engine's existing
//! `AutomatedLinear` ramps keep owning manual glides and automation, and
//! an external key arrives as the level `KeyPath::condition` already
//! produces, so there is no second key router.
//!
//! Callback rules: only `new` allocates (the GATE lookahead line).
//! `process*`, `reset`, the meters and `Gate::copy_state_from` are
//! allocation-, lock- and panic-free and O(1) per frame. The other four
//! kernels are `Copy`, so a state-preserving graph swap is an assignment.

pub mod common;
pub mod deess;
pub mod gate;
pub mod glue;
pub mod multiband;
pub mod transient;

pub use common::Frame;

#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
mod tests {
    use super::Frame;
    use super::deess::{DeEss, DeEssControls};
    use super::gate::{Gate, GateControls};
    use super::glue::{Glue, GlueControls};
    use super::multiband::{Multiband, MultibandControls};
    use super::test_support::{BLOCKS, Noise, RATES, sine};
    use super::transient::{Transient, TransientControls};

    /// All five devices behind one call, so the block tests cover each.
    struct Chain {
        gate: Gate,
        transient: Transient,
        glue: Glue,
        multiband: Multiband,
        deess: DeEss,
    }

    struct Knobs {
        gate: GateControls,
        transient: TransientControls,
        glue: GlueControls,
        multiband: MultibandControls,
        deess: DeEssControls,
    }

    impl Chain {
        fn new(rate: u32, knobs: &Knobs) -> Self {
            Self {
                gate: Gate::new(rate, 2.0),
                transient: Transient::new(rate),
                glue: Glue::new(rate),
                multiband: Multiband::new(rate, &knobs.multiband),
                deess: DeEss::new(rate, &knobs.deess),
            }
        }

        fn process(&mut self, x: Frame, k: &Knobs) -> [Frame; 5] {
            [
                self.gate.process(x, &k.gate),
                self.transient.process(x, &k.transient),
                self.glue.process(x, &k.glue),
                self.multiband.process(x, &k.multiband),
                self.deess.process(x, &k.deess),
            ]
        }
    }

    /// Knob positions as a function of the frame index: they move only at
    /// the start of a 100-frame segment, like a block-edge retarget.
    fn knobs_at(i: usize) -> Knobs {
        let step = (i / 100 % 7) as f32 / 6.0;
        let mut multiband = MultibandControls {
            crossover_low_hz: 100.0 + 400.0 * step,
            crossover_high_hz: 2000.0 + 6000.0 * step,
            ..MultibandControls::default()
        };
        multiband.bands[1].above_threshold_db = -40.0 * step;
        multiband.bands[1].above_ratio = 1.0 + 7.0 * step;
        Knobs {
            gate: GateControls {
                threshold_db: -50.0 + 30.0 * step,
                mix: 1.0 - 0.5 * step,
                ..GateControls::default()
            },
            transient: TransientControls {
                attack: 2.0 * step - 1.0,
                sustain: 1.0 - 2.0 * step,
            },
            glue: GlueControls {
                threshold_db: -30.0 * step,
                clip: step > 0.5,
                ..GlueControls::default()
            },
            multiband,
            deess: DeEssControls {
                frequency_hz: 3000.0 + 6000.0 * step,
                listen: step == 1.0,
                ..DeEssControls::default()
            },
        }
    }

    fn input(rate: u32, i: usize, noise: &mut Noise) -> Frame {
        let burst = if i % (rate as usize / 5) < rate as usize / 50 {
            0.7
        } else {
            0.05
        };
        [
            sine(110.0, rate, i, burst) + 0.1 * noise.next(),
            sine(3500.0, rate, i, burst * 0.5) + 0.1 * noise.next(),
        ]
    }

    #[test]
    fn nonuniform_blocks_and_tails_give_the_same_frames_as_one_stream() {
        for rate in RATES {
            let frames = rate as usize;
            let mut whole = Chain::new(rate, &knobs_at(0));
            let mut noise = Noise::new(99);
            let reference: Vec<[Frame; 5]> = (0..frames)
                .map(|i| whole.process(input(rate, i, &mut noise), &knobs_at(i)))
                .collect();
            for (offset, _) in BLOCKS.iter().enumerate() {
                let mut chunked = Chain::new(rate, &knobs_at(0));
                let mut noise = Noise::new(99);
                let mut i = 0;
                let mut block = offset;
                while i < frames {
                    // Cycle through the block sizes, ending on a short tail.
                    let len = BLOCKS[block % BLOCKS.len()].min(frames - i);
                    block += 1;
                    for _ in 0..len {
                        let out = chunked.process(input(rate, i, &mut noise), &knobs_at(i));
                        assert_eq!(out, reference[i], "{rate} Hz frame {i}");
                        i += 1;
                    }
                }
            }
            for out in &reference {
                for frame in out {
                    assert!(frame[0].is_finite() && frame[1].is_finite());
                    assert!(frame[0].abs() < 16.0 && frame[1].abs() < 16.0);
                }
            }
        }
    }
}
