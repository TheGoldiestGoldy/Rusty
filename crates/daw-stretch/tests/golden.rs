// SPDX-License-Identifier: GPL-3.0-or-later
//! Slice 1 qualification tests for the vendored Signalsmith shim: golden output
//! hashes, run-to-run and host-block determinism, zero allocation on the process
//! path, latency values and API shape errors.
//!
//! `Grid` below is a **test fixture**, not the product adapter (slice 2). It
//! drives the stretcher in fixed 64-frame quanta whose input counts come only
//! from the quantum index, the property the qualification showed is required for
//! output that does not depend on the host callback size.

use daw_stretch::{Preset, StretchError, Stretcher, probe};
use std::collections::VecDeque;

const QUANTUM: usize = 64;
const SEED: u32 = 7;
const BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const PRIME: u64 = 0x0000_0100_0000_01b3;

/// Integer-only synthetic programme (saws, a triangle, noise bursts): no libm
/// call, so the source is identical on every platform.
fn source(frames: usize, sample_rate: u32) -> [Vec<f32>; 2] {
    let mut state: u32 = 0x9E37_79B9;
    let mut noise = move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        (state >> 8) as i32 - (1 << 23)
    };
    let step = |hz: u64| ((hz << 32) / u64::from(sample_rate)) as u32;
    let (a, b, c) = (step(220), step(331), step(440));
    let (mut pa, mut pb, mut pc) = (0u32, 0u32, 0u32);
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    let saw = |p: u32| (p >> 8) as i32 - (1 << 23);
    let tri = |p: u32| (saw(p).abs() << 1) - (1 << 23);
    for i in 0..frames {
        let burst = if (i / (sample_rate as usize / 8)).is_multiple_of(4) {
            noise() >> 3
        } else {
            0
        };
        let bed = (saw(pa) >> 2) + (tri(pb) >> 2) + (saw(pc) >> 3);
        left.push((bed + burst) as f32 / (1 << 24) as f32);
        right.push((bed / 2 + tri(pc) / 4 - burst) as f32 / (1 << 24) as f32);
        pa = pa.wrapping_add(a);
        pb = pb.wrapping_add(b);
        pc = pc.wrapping_add(c);
    }
    [left, right]
}

struct Grid<'a> {
    stretcher: Stretcher,
    source: &'a [Vec<f32>; 2],
    speed: f64,
    carry: f64,
    position: usize,
    input: [Vec<f32>; 2],
    quantum_out: [Vec<f32>; 2],
    fifo: [VecDeque<f32>; 2],
}

impl<'a> Grid<'a> {
    fn new(sample_rate: u32, speed: f64, semitones: f32, source: &'a [Vec<f32>; 2]) -> Self {
        let mut stretcher = Stretcher::new(2, sample_rate, Preset::DefaultSplit, SEED).unwrap();
        stretcher.set_transpose_semitones(semitones);
        let preroll = vec![0.0f32; stretcher.preroll_frames()];
        stretcher.seek(&[&preroll, &preroll], speed).unwrap();
        Self {
            stretcher,
            source,
            speed,
            carry: 0.0,
            position: 0,
            input: [vec![0.0; QUANTUM * 4], vec![0.0; QUANTUM * 4]],
            quantum_out: [vec![0.0; QUANTUM], vec![0.0; QUANTUM]],
            fifo: [
                VecDeque::with_capacity(QUANTUM * 8),
                VecDeque::with_capacity(QUANTUM * 8),
            ],
        }
    }

    fn run_quantum(&mut self) {
        self.carry += self.speed * QUANTUM as f64;
        let take = self.carry.floor() as usize;
        self.carry -= take as f64;
        for channel in 0..2 {
            for i in 0..take {
                self.input[channel][i] = self.source[channel]
                    .get(self.position + i)
                    .copied()
                    .unwrap_or(0.0);
            }
        }
        self.position += take;
        let [in_l, in_r] = &self.input;
        let [out_l, out_r] = &mut self.quantum_out;
        self.stretcher
            .process(
                &[&in_l[..take], &in_r[..take]],
                &mut [&mut out_l[..], &mut out_r[..]],
            )
            .unwrap();
        for channel in 0..2 {
            self.fifo[channel].extend(self.quantum_out[channel].iter().copied());
        }
    }

    /// One host callback of `frames` frames, appended to `out`.
    fn render(&mut self, frames: usize, out: &mut [Vec<f32>; 2]) {
        while self.fifo[0].len() < frames {
            self.run_quantum();
        }
        for (channel, queue) in out.iter_mut().zip(self.fifo.iter_mut()) {
            for _ in 0..frames {
                channel.push(queue.pop_front().unwrap());
            }
        }
    }
}

fn render(
    sample_rate: u32,
    speed: f64,
    semitones: f32,
    host_block: usize,
    odd_first: usize,
) -> [Vec<f32>; 2] {
    let total = sample_rate as usize;
    let src = source(total * 2 + 4096, sample_rate);
    let mut grid = Grid::new(sample_rate, speed, semitones, &src);
    let mut out = [Vec::with_capacity(total), Vec::with_capacity(total)];
    let mut done = 0;
    if odd_first > 0 {
        done = odd_first.min(total);
        grid.render(done, &mut out);
    }
    while done < total {
        let n = host_block.min(total - done);
        grid.render(n, &mut out);
        done += n;
    }
    out
}

fn fnv(out: &[Vec<f32>; 2]) -> u64 {
    let mut hash = BASIS;
    for channel in out {
        for sample in channel {
            hash = (hash ^ u64::from(sample.to_bits())).wrapping_mul(PRIME);
        }
    }
    hash
}

const RATES: [u32; 3] = [44_100, 48_000, 96_000];
/// (speed, semitones): pitch only; slower; faster with pitch; beyond the 2x
/// slow-down where the library randomises phases (the seeded path).
const CASES: [(f64, f32); 4] = [(1.0, 3.0), (0.75, 0.0), (1.3, 2.0), (0.4, 0.0)];

/// Golden FNV-1a hashes of the first second of output, host block 128, seed 7,
/// for each RATES x CASES entry in order. They pin the vendored headers, the
/// shim and the compiler flags; regenerate deliberately (and bump the engine
/// revision) with
/// `GOLDEN_PRINT=1 cargo test -p daw-stretch --test golden print_goldens -- --nocapture`.
const GOLDEN: [u64; 12] = [
    0xc4fe82a1d1a0d31c, // 44100 Hz speed 1 +3 st
    0xae47ef5194c8e994, // 44100 Hz speed 0.75 +0 st
    0x39689d9d5495e420, // 44100 Hz speed 1.3 +2 st
    0xb6cba5bd94fbc33e, // 44100 Hz speed 0.4 +0 st
    0xac27dc57e9533484, // 48000 Hz speed 1 +3 st
    0x8d3871dbb34e879f, // 48000 Hz speed 0.75 +0 st
    0x3d1d13eee40749a0, // 48000 Hz speed 1.3 +2 st
    0x60b7bc40ecf65530, // 48000 Hz speed 0.4 +0 st
    0x511d70f0aad4ae44, // 96000 Hz speed 1 +3 st
    0x16e80b60951117f6, // 96000 Hz speed 0.75 +0 st
    0x74d06e4300c9fd43, // 96000 Hz speed 1.3 +2 st
    0x53975b0337e7b550, // 96000 Hz speed 0.4 +0 st
];

#[test]
fn print_goldens() {
    if std::env::var_os("GOLDEN_PRINT").is_none() {
        return;
    }
    for rate in RATES {
        for (speed, semitones) in CASES {
            println!(
                "    0x{:016x}, // {rate} Hz speed {speed} {semitones:+} st",
                fnv(&render(rate, speed, semitones, 128, 0))
            );
        }
    }
}

#[test]
fn output_matches_the_golden_hashes() {
    let mut index = 0;
    for rate in RATES {
        for (speed, semitones) in CASES {
            let got = fnv(&render(rate, speed, semitones, 128, 0));
            assert_eq!(
                got, GOLDEN[index],
                "{rate} Hz speed {speed} {semitones:+} st: 0x{got:016x}"
            );
            index += 1;
        }
    }
}

#[test]
fn identical_runs_and_any_host_block_give_identical_bits() {
    for rate in RATES {
        for (speed, semitones) in CASES {
            let reference = fnv(&render(rate, speed, semitones, 128, 0));
            assert_eq!(
                reference,
                fnv(&render(rate, speed, semitones, 128, 0)),
                "run to run {rate} Hz speed {speed}"
            );
            for block in [1, 64, 257] {
                assert_eq!(
                    reference,
                    fnv(&render(rate, speed, semitones, block, 0)),
                    "host block {block} {rate} Hz speed {speed}"
                );
            }
            assert_eq!(
                reference,
                fnv(&render(rate, speed, semitones, 257, 101)),
                "odd first block {rate} Hz speed {speed}"
            );
        }
    }
}

#[test]
fn the_seed_matters_only_beyond_a_two_times_slow_down() {
    let src = source(48_000 * 2 + 4096, 48_000);
    let run = |speed: f64, seed: u32| {
        let mut stretcher = Stretcher::new(2, 48_000, Preset::DefaultSplit, seed).unwrap();
        let preroll = vec![0.0f32; stretcher.preroll_frames()];
        stretcher.seek(&[&preroll, &preroll], speed).unwrap();
        let mut hash = BASIS;
        let mut position = 0usize;
        let mut carry = 0.0f64;
        let (mut ol, mut or) = (vec![0.0f32; 64], vec![0.0f32; 64]);
        for _ in 0..600 {
            carry += speed * 64.0;
            let take = carry.floor() as usize;
            carry -= take as f64;
            let (l, r) = (
                &src[0][position..position + take],
                &src[1][position..position + take],
            );
            position += take;
            stretcher
                .process(&[l, r], &mut [&mut ol[..], &mut or[..]])
                .unwrap();
            for s in ol.iter().chain(or.iter()) {
                hash = (hash ^ u64::from(s.to_bits())).wrapping_mul(PRIME);
            }
        }
        hash
    };
    assert_eq!(run(0.75, 1), run(0.75, 2), "no randomisation up to 2x");
    assert_ne!(run(0.4, 1), run(0.4, 2), "seed must matter beyond 2x");
    assert_eq!(run(0.4, 1), run(0.4, 1));
}

#[test]
fn the_process_path_makes_no_heap_calls() {
    // Positive control first: the counter must see a deliberate allocation.
    assert!(probe::count_cpp_heap_calls(probe::allocate_once) >= 2);
    for preset in [Preset::DefaultSplit, Preset::Cheaper] {
        let mut stretcher = Stretcher::new(2, 48_000, preset, SEED).unwrap();
        let src = source(48_000 * 4, 48_000);
        let preroll = vec![0.0f32; stretcher.preroll_frames()];
        let (mut ol, mut or) = (vec![0.0f32; 128], vec![0.0f32; 128]);
        let mut position = 0usize;
        let mut run =
            |stretcher: &mut Stretcher, position: &mut usize, speed: f64, blocks: usize| {
                for _ in 0..blocks {
                    let take = (128.0 * speed) as usize;
                    let (l, r) = (
                        &src[0][*position..*position + take],
                        &src[1][*position..*position + take],
                    );
                    *position += take;
                    stretcher
                        .process(&[l, r], &mut [&mut ol[..], &mut or[..]])
                        .unwrap();
                }
            };
        run(&mut stretcher, &mut position, 0.75, 200);
        let calls = probe::count_cpp_heap_calls(|| {
            run(&mut stretcher, &mut position, 0.75, 400);
            position = 0;
            run(&mut stretcher, &mut position, 0.3, 100);
            for i in 0..100 {
                stretcher.set_transpose_semitones((i % 7) as f32);
            }
            for _ in 0..20 {
                stretcher.reset();
                stretcher.seek(&[&preroll, &preroll], 0.75).unwrap();
                position = 0;
                run(&mut stretcher, &mut position, 1.0, 5);
            }
        });
        assert_eq!(calls, 0, "{preset:?}: C++ heap calls on the process path");
    }
}

#[test]
fn reported_latencies_are_pinned_per_sample_rate() {
    // (rate, input, output) for DefaultSplit; output includes one interval.
    for (rate, input, output) in [
        (44_100, 2_646, 3_969),
        (48_000, 2_880, 4_320),
        (96_000, 5_760, 8_640),
    ] {
        let s = Stretcher::new(2, rate, Preset::DefaultSplit, SEED).unwrap();
        assert_eq!(
            (s.input_latency(), s.output_latency()),
            (input, output),
            "{rate} Hz"
        );
        assert_eq!(s.preroll_frames(), s.block_samples() + s.interval_samples());
    }
}

#[test]
fn bad_arguments_are_errors_not_undefined_behaviour() {
    for (channels, rate) in [(0, 48_000), (3, 48_000), (2, 100)] {
        assert_eq!(
            Stretcher::new(channels, rate, Preset::DefaultSplit, 1).err(),
            Some(StretchError::Create)
        );
    }
    let mut s = Stretcher::new(2, 48_000, Preset::DefaultSplit, 1).unwrap();
    let a = [0.0f32; 16];
    let mut b = [0.0f32; 16];
    let mut c = [0.0f32; 16];
    let short = [0.0f32; 8];
    assert_eq!(
        s.process(&[&a[..]], &mut [&mut b[..]]),
        Err(StretchError::Shape)
    );
    assert_eq!(
        s.process(&[&a[..], &short[..]], &mut [&mut b[..], &mut c[..]]),
        Err(StretchError::Shape)
    );
    assert_eq!(
        s.process(&[&a[..], &a[..]], &mut [&mut b[..]]),
        Err(StretchError::Shape)
    );
    assert!(
        s.process(&[&a[..], &a[..]], &mut [&mut b[..], &mut c[..]])
            .is_ok()
    );
    s.set_transpose_semitones(f32::NAN);
    let mono = Stretcher::new(1, 44_100, Preset::DefaultSplit, 1).unwrap();
    assert_eq!(mono.channels(), 1);
}
