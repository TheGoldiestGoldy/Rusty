// SPDX-License-Identifier: GPL-3.0-or-later
//! Agent 370 per-instance CPU measurement for the isolated kernels.
//!
//! Each device processes 10 s of deterministic stereo programme material
//! (bursts plus seeded noise) in fixed blocks, with every control moving at
//! each block edge. The wall time of every block is recorded; the report
//! gives median and 99th-percentile ns per block, ns per frame and the
//! share of the block's real-time budget the median uses.
//!
//! CPU time of a kernel in a tight loop on one machine. It is not a
//! real-time deadline result for the product callback, and numbers from
//! different machines are not comparable.

#[path = "../../crates/daw-engine/src/effects/dynamics370/mod.rs"]
#[allow(dead_code)]
mod dynamics370;

use dynamics370::Frame;
use dynamics370::deess::{DeEss, DeEssControls};
use dynamics370::gate::{Gate, GateControls};
use dynamics370::glue::{Glue, GlueControls};
use dynamics370::multiband::{Multiband, MultibandControls};
use dynamics370::transient::{Transient, TransientControls};
use std::hint::black_box;
use std::time::Instant;

const SECONDS: usize = 10;
const REPETITIONS: usize = 3;

struct Noise(u32);

impl Noise {
    fn sample(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}

fn programme(rate: u32) -> Vec<Frame> {
    let mut noise = Noise(0x5eed);
    (0..rate as usize * SECONDS)
        .map(|i| {
            let t = i as f32 / rate as f32;
            let burst = if i % (rate as usize / 4) < rate as usize / 40 {
                0.8
            } else {
                0.05
            };
            let tone = (std::f32::consts::TAU * 110.0 * t).sin() * burst;
            [
                tone + 0.05 * noise.sample(),
                tone * 0.7 + 0.05 * noise.sample(),
            ]
        })
        .collect()
}

fn percentile(sorted: &[u64], p: f64) -> u64 {
    let index = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[index]
}

fn measure(
    name: &str,
    rate: u32,
    block: usize,
    input: &[Frame],
    mut process: impl FnMut(Frame, f32) -> Frame,
) {
    let mut times = Vec::with_capacity(input.len() / block * REPETITIONS);
    let mut sink = 0.0_f32;
    for _ in 0..REPETITIONS {
        for (index, chunk) in input.chunks(block).enumerate() {
            let phase = (index % 32) as f32 / 31.0;
            let start = Instant::now();
            for &frame in chunk {
                let y = process(frame, phase);
                sink += y[0];
            }
            times.push(start.elapsed().as_nanos() as u64);
        }
    }
    black_box(sink);
    times.sort_unstable();
    let median = percentile(&times, 0.5);
    let p99 = percentile(&times, 0.99);
    let max = *times.last().unwrap_or(&0);
    let budget_ns = block as f64 / f64::from(rate) * 1e9;
    println!(
        "| {name} | {rate} | {block} | {} | {median} | {p99} | {max} | {:.1} | {:.3} % |",
        times.len(),
        median as f64 / block as f64,
        100.0 * median as f64 / budget_ns,
    );
}

fn main() {
    println!(
        "| device | rate | block | blocks timed | median ns/block | p99 ns/block | max ns/block | median ns/frame | median share of budget |"
    );
    println!("| --- | --- | --- | --- | --- | --- | --- | --- | --- |");
    for rate in [48_000, 96_000] {
        let input = programme(rate);
        for block in [128, 512] {
            let mut gate = Gate::new(rate, 5.0);
            measure("GATE (5 ms lookahead)", rate, block, &input, |x, p| {
                let c = GateControls {
                    threshold_db: -40.0 + 10.0 * p,
                    release_ms: 25.0 + 200.0 * p,
                    ..GateControls::default()
                };
                gate.process(x, &c)
            });
            let mut transient = Transient::new(rate);
            measure("TRANSIENT", rate, block, &input, |x, p| {
                let c = TransientControls {
                    attack: 2.0 * p - 1.0,
                    sustain: 0.5 - p,
                };
                transient.process(x, &c)
            });
            let mut glue = Glue::new(rate);
            measure("GLUE (clip on)", rate, block, &input, |x, p| {
                let c = GlueControls {
                    threshold_db: -20.0 * p,
                    clip: true,
                    mix: 0.8,
                    ..GlueControls::default()
                };
                glue.process(x, &c)
            });
            let mut mb_controls = MultibandControls::default();
            let mut multiband = Multiband::new(rate, &mb_controls);
            measure(
                "MULTIBAND (moving crossovers)",
                rate,
                block,
                &input,
                |x, p| {
                    mb_controls.crossover_low_hz = 150.0 + 100.0 * p;
                    mb_controls.crossover_high_hz = 2000.0 + 1000.0 * p;
                    for band in &mut mb_controls.bands {
                        band.above_threshold_db = -30.0;
                        band.above_ratio = 4.0;
                        band.below_threshold_db = -50.0;
                        band.below_ratio = 0.5 + p;
                    }
                    multiband.process(x, &mb_controls)
                },
            );
            let mut ds_controls = DeEssControls::default();
            let mut deess = DeEss::new(rate, &ds_controls);
            measure("DE-ESS (moving frequency)", rate, block, &input, |x, p| {
                ds_controls.frequency_hz = 5000.0 + 2000.0 * p;
                deess.process(x, &ds_controls)
            });
        }
    }
}
