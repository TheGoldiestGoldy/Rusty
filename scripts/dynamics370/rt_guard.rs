// SPDX-License-Identifier: GPL-3.0-or-later
//! Agent 370 kernel allocation guard. Compiles the exact kernel sources
//! from `crates/daw-engine/src/effects/dynamics370/` with a counting global
//! allocator and checks that processing, moving controls, meters and
//! `reset` allocate nothing on the calling thread.
//!
//! This proves the kernels' own code paths only. It is not the product's
//! `crates/daw-engine/tests/rt_no_alloc.rs`, which must still be extended
//! and rerun after integration (contract section 5).
//!
//! Run through `scripts/dynamics370/run-kernel-checks.sh`.

#[path = "../../crates/daw-engine/src/effects/dynamics370/mod.rs"]
#[allow(dead_code)]
mod dynamics370;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

fn count() {
    let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
}

// SAFETY: forwards every call unchanged to the system allocator and only
// increments a thread-local counter.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count();
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn allocations() -> usize {
    ALLOCATIONS.with(Cell::get)
}

#[cfg(test)]
mod rt {
    use super::allocations;
    use super::dynamics370::Frame;
    use super::dynamics370::deess::{DeEss, DeEssControls};
    use super::dynamics370::gate::{Gate, GateControls};
    use super::dynamics370::glue::{Glue, GlueControls};
    use super::dynamics370::multiband::{Multiband, MultibandControls};
    use super::dynamics370::transient::{Transient, TransientControls};

    const RATES: [u32; 4] = [44_100, 48_000, 88_200, 96_000];

    fn signal(i: usize, rate: u32) -> Frame {
        let t = i as f32 / rate as f32;
        let burst = if i % (rate as usize / 4) < rate as usize / 40 {
            0.9
        } else {
            0.02
        };
        let x = (std::f32::consts::TAU * 97.0 * t).sin() * burst;
        let bad = if i % 9973 == 5 { f32::NAN } else { 0.0 };
        [
            x + bad,
            (std::f32::consts::TAU * 5100.0 * t).sin() * burst * 0.5,
        ]
    }

    /// Run `frames` of processing with every control moving each 64 frames
    /// and assert the processing thread allocated nothing.
    fn guard(name: &str, rate: u32, mut step: impl FnMut(usize, f32) -> Frame) {
        let before = allocations();
        let mut sum = 0.0_f32;
        for i in 0..rate as usize {
            let phase = (i / 64 % 16) as f32 / 15.0;
            let y = step(i, phase);
            if y[0].is_finite() {
                sum += y[0].abs();
            }
        }
        let after = allocations();
        assert_eq!(after - before, 0, "{name} at {rate} Hz allocated");
        assert!(sum.is_finite());
    }

    #[test]
    fn rt_gate_moving_controls_lookahead_meter_reset_and_state_copy_do_not_allocate() {
        for rate in RATES {
            let mut gate = Gate::new(rate, 5.0);
            let mut spare = Gate::new(rate, 5.0);
            guard("gate", rate, |i, p| {
                let c = GateControls {
                    threshold_db: -60.0 + 50.0 * p,
                    range_db: -80.0 + 70.0 * p,
                    attack_ms: 0.05 + 20.0 * p,
                    hold_ms: 200.0 * p,
                    release_ms: 25.0 + 500.0 * p,
                    hysteresis_db: 10.0 * p,
                    mix: p,
                };
                let y = if i % 2 == 0 {
                    gate.process(signal(i, rate), &c)
                } else {
                    gate.process_keyed(signal(i, rate), p, &c)
                };
                if i % 512 == 0 {
                    let _ = gate.take_reduction_db();
                }
                if i % 20_000 == 0 {
                    gate.reset();
                }
                if i % 10_000 == 7 {
                    assert!(spare.copy_state_from(&gate));
                }
                y
            });
        }
    }

    #[test]
    fn rt_transient_moving_controls_and_reset_do_not_allocate() {
        for rate in RATES {
            let mut device = Transient::new(rate);
            guard("transient", rate, |i, p| {
                let c = TransientControls {
                    attack: 2.0 * p - 1.0,
                    sustain: 1.0 - 2.0 * p,
                };
                if i % 20_000 == 0 {
                    device.reset();
                }
                device.process(signal(i, rate), &c)
            });
        }
    }

    #[test]
    fn rt_glue_moving_controls_meter_and_reset_do_not_allocate() {
        for rate in RATES {
            let mut glue = Glue::new(rate);
            guard("glue", rate, |i, p| {
                let c = GlueControls {
                    threshold_db: -40.0 * p,
                    ratio: [2.0, 4.0, 10.0][i / 64 % 3],
                    attack_ms: 0.1 + 29.0 * p,
                    release_ms: 50.0 + 1000.0 * p,
                    makeup_db: 24.0 * p,
                    range_db: 24.0 * p,
                    clip: p > 0.5,
                    mix: p,
                };
                if i % 512 == 0 {
                    let _ = glue.take_reduction_db();
                }
                if i % 20_000 == 0 {
                    glue.reset();
                }
                if i % 3 == 0 {
                    glue.process_keyed(signal(i, rate), p, &c)
                } else {
                    glue.process(signal(i, rate), &c)
                }
            });
        }
    }

    #[test]
    fn rt_multiband_moving_crossovers_solo_and_reset_do_not_allocate() {
        for rate in RATES {
            let mut c = MultibandControls::default();
            let mut device = Multiband::new(rate, &c);
            guard("multiband", rate, |i, p| {
                c.crossover_low_hz = 40.0 + 900.0 * p;
                c.crossover_high_hz = 400.0 + 15_000.0 * (1.0 - p);
                for (b, band) in c.bands.iter_mut().enumerate() {
                    band.above_threshold_db = -50.0 * p;
                    band.above_ratio = 0.5 + 19.0 * p;
                    band.below_threshold_db = -70.0 * p;
                    band.below_ratio = 0.25 + 7.0 * (1.0 - p);
                    band.gain_db = 24.0 * p - 12.0;
                    band.solo = (i / 4096) % 4 == b;
                }
                c.attack_ms = 0.1 + 100.0 * p;
                c.release_ms = 5.0 + 1000.0 * p;
                c.output_db = -12.0 * p;
                if i % 20_000 == 0 {
                    device.reset();
                }
                device.process(signal(i, rate), &c)
            });
        }
    }

    #[test]
    fn rt_deess_moving_frequency_listen_meter_and_reset_do_not_allocate() {
        for rate in RATES {
            let mut c = DeEssControls::default();
            let mut device = DeEss::new(rate, &c);
            guard("de-ess", rate, |i, p| {
                c.frequency_hz = 2000.0 + 10_000.0 * p;
                c.threshold_db = -60.0 * p;
                c.range_db = 24.0 * p;
                c.listen = (i / 8192) % 2 == 1;
                if i % 512 == 0 {
                    let _ = device.take_reduction_db();
                }
                if i % 20_000 == 0 {
                    device.reset();
                }
                device.process(signal(i, rate), &c)
            });
        }
    }

    #[test]
    fn rt_counter_detects_an_allocation() {
        // The guard must be able to fail.
        let before = allocations();
        let v = vec![1_u8; 32];
        assert!(allocations() > before);
        drop(v);
    }
}
