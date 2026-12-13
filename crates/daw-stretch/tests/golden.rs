// SPDX-License-Identifier: GPL-3.0-or-later
//! Slice 1 qualification tests for the vendored Signalsmith shim: golden output
//! hashes, run-to-run and host-block determinism, zero allocation on the process
//! path, latency values and API shape errors.
//!
//! `Grid` below is a **test fixture** written independently of the product
//! adapter (`GridStretcher`); a test proves the two agree bit for bit. It
//! drives the stretcher in fixed 64-frame quanta whose input counts come only
//! from the quantum index, the property the qualification showed is required for
//! output that does not depend on the host callback size.

use daw_stretch::{GridStretcher, Preset, StretchError, Stretcher, probe};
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

/// A compact stored reference for one case: per-2048-frame RMS and peak for
/// both channels, plus every 509th sample of the left channel.
const BLOCK: usize = 2048;
const STRIDE: usize = 509;

struct Reference {
    blocks: Vec<[f32; 4]>,
    samples: Vec<f32>,
}

fn summarise(out: &[Vec<f32>; 2]) -> Reference {
    let mut blocks = Vec::new();
    for start in (0..out[0].len()).step_by(BLOCK) {
        let end = (start + BLOCK).min(out[0].len());
        let mut m = [0.0f32; 4];
        for (c, channel) in out.iter().enumerate() {
            let slice = &channel[start..end];
            m[c] = (slice.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / slice.len() as f64)
                .sqrt() as f32;
            m[2 + c] = slice.iter().fold(0.0f32, |p, v| p.max(v.abs()));
        }
        blocks.push(m);
    }
    let samples = out[0].iter().step_by(STRIDE).copied().collect();
    Reference { blocks, samples }
}

/// Whole-output statistics: RMS of each channel and the largest peak.
fn global(r: &Reference, frames: usize) -> [f32; 3] {
    let (mut sum, mut peak) = ([0.0f64; 2], 0.0f32);
    for (i, b) in r.blocks.iter().enumerate() {
        let len = BLOCK.min(frames - i * BLOCK) as f64;
        for c in 0..2 {
            sum[c] += f64::from(b[c]).powi(2) * len;
        }
        peak = peak.max(b[2]).max(b[3]);
    }
    [
        (sum[0] / frames as f64).sqrt() as f32,
        (sum[1] / frames as f64).sqrt() as f32,
        peak,
    ]
}

fn reference_text(rate: u32, speed: f64, semitones: f32, r: &Reference) -> String {
    let join = |values: &mut dyn Iterator<Item = f32>| {
        values
            .map(|v| format!("{v:e}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    format!(
        "case {rate} {speed} {semitones}\nblocks {}\nsamples {}\n",
        join(&mut r.blocks.iter().flatten().copied()),
        join(&mut r.samples.iter().copied())
    )
}

fn stored_references() -> Vec<Reference> {
    let mut list = Vec::new();
    let mut lines = include_str!("reference.txt").lines();
    while let Some(header) = lines.next() {
        assert!(header.starts_with("case "), "{header}");
        let numbers = |line: &str, tag: &str| -> Vec<f32> {
            line.strip_prefix(tag)
                .unwrap()
                .split_whitespace()
                .map(|t| t.parse().unwrap())
                .collect()
        };
        let flat = numbers(lines.next().unwrap(), "blocks ");
        let blocks = flat
            .chunks_exact(4)
            .map(|c| [c[0], c[1], c[2], c[3]])
            .collect();
        let samples = numbers(lines.next().unwrap(), "samples ");
        list.push(Reference { blocks, samples });
    }
    list
}

/// Regenerate `tests/reference.txt` deliberately (and bump the engine revision):
/// `GOLDEN_PRINT=1 cargo test -p daw-stretch --test golden print_reference -- --nocapture`
/// then keep only the lines starting with `case`, `blocks` and `samples`.
#[test]
fn print_reference() {
    if std::env::var_os("GOLDEN_PRINT").is_none() {
        return;
    }
    for rate in RATES {
        for (speed, semitones) in CASES {
            let out = render(rate, speed, semitones, 128, 0);
            print!(
                "{}",
                reference_text(rate, speed, semitones, &summarise(&out))
            );
        }
    }
}

/// Cross-environment comparison against the stored reference, with numeric
/// bounds instead of hashes: the library calls libm and, beyond a 2x slow-down,
/// the C++ standard library's random distribution, whose results can differ in
/// the last bits (or, for the random path, in the stream) between toolchains.
/// Bit identity is still required on one build: see the next test.
///
/// Bounds (see the comment on each constant for the measured spread):
/// * deterministic cases (speed >= 0.5): sampled values and per-block RMS/peak.
/// * the randomised case (speed 0.4, phases drawn from the library's RNG): only
///   energy statistics per block, because a different RNG stream gives a
///   different but equally valid waveform.
#[test]
fn output_stays_within_tolerance_of_the_stored_reference() {
    let references = stored_references();
    assert_eq!(references.len(), RATES.len() * CASES.len());
    let mut problems = Vec::new();
    let mut index = 0;
    for rate in RATES {
        for (speed, semitones) in CASES {
            let got = summarise(&render(rate, speed, semitones, 128, 0));
            let want = &references[index];
            index += 1;
            let label = format!("{rate} Hz speed {speed} {semitones:+} st");
            if got.blocks.len() != want.blocks.len() || got.samples.len() != want.samples.len() {
                problems.push(format!("{label}: length changed"));
                continue;
            }
            let sample_err = got
                .samples
                .iter()
                .zip(&want.samples)
                .fold(0.0f32, |m, (g, w)| m.max((g - w).abs()));
            let (mut rms_err, mut peak_err) = (0.0f32, 0.0f32);
            for (g, w) in got.blocks.iter().zip(&want.blocks) {
                for c in 0..2 {
                    rms_err = rms_err.max((g[c] - w[c]).abs() / w[c].max(RMS_FLOOR));
                    peak_err = peak_err.max((g[2 + c] - w[2 + c]).abs());
                }
            }
            println!(
                "{label}: sample_max_abs={sample_err:.3e} block_rms_rel={rms_err:.3e} block_peak_abs={peak_err:.3e}"
            );
            let randomised = speed < 0.5;
            if randomised {
                let (g, w) = (global(&got, rate as usize), global(want, rate as usize));
                let rms = (g[0] - w[0]).abs().max((g[1] - w[1]).abs()) / w[0].min(w[1]);
                let peak = (g[2] - w[2]).abs() / w[2];
                println!("{label}: global_rms_rel={rms:.3e} global_peak_rel={peak:.3e}");
                if rms > RANDOM_RMS_TOLERANCE || peak > RANDOM_PEAK_TOLERANCE {
                    problems.push(format!(
                        "{label}: energy statistics moved (rms {rms:e}, peak {peak:e})"
                    ));
                }
                continue;
            }
            if sample_err > SAMPLE_TOLERANCE {
                problems.push(format!("{label}: sampled values differ by {sample_err:e}"));
            }
            if rms_err > RMS_TOLERANCE {
                problems.push(format!(
                    "{label}: block RMS differs by {rms_err:e} (relative)"
                ));
            }
            if peak_err > PEAK_TOLERANCE {
                problems.push(format!("{label}: block peak differs by {peak_err:e}"));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Blocks quieter than this RMS are compared against this floor, so a near-silent
/// block cannot turn rounding noise into a large relative error.
const RMS_FLOOR: f32 = 1e-3;
/// Deterministic cases. Measured spread when the shim was rebuilt with
/// `-O3 -march=native -ffp-contract=fast` (FMA contraction, the largest
/// legitimate floating-point difference found) under GCC 16 and Clang 23:
/// sampled values up to 5.7e-3 absolute (most cases below 1e-3), block RMS up
/// to 5.7e-4 relative, block peaks up to 3.9e-3 absolute. With the shipped
/// `-ffp-contract=off -O2` flags GCC and Clang were bit-identical to the
/// stored reference. Bounds keep a margin of 3.5x or more over those spreads
/// and are still far below the changes a real regression makes (a drift of a
/// few frames or a few cents moves sampled values by 0.1 or more).
const SAMPLE_TOLERANCE: f32 = 2.0e-2;
const RMS_TOLERANCE: f32 = 5.0e-3;
const PEAK_TOLERANCE: f32 = 2.0e-2;
/// The randomised slow-down case (speed 0.4) draws phases from the C++ library's
/// generator, so another standard library or seed gives a different but equally
/// valid waveform. Over seeds 1-5 and 99 at all three rates the whole-output RMS
/// moved by at most 4.8e-3 relative and the peak by at most 15%; the bounds
/// below keep a margin of about 4x and 2.6x. Only energy is checked here: sample
/// level regressions of this path are covered by the deterministic cases, by the
/// bit-identity tests and by the seed test.
const RANDOM_RMS_TOLERANCE: f32 = 2.0e-2;
const RANDOM_PEAK_TOLERANCE: f32 = 0.4;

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
    for preset in [Preset::DefaultSplit, Preset::Cheaper, Preset::PitchAccurate] {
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

/// The product adapter must produce exactly the bits of the independent fixture
/// above, for every case, rate and host block size.
#[test]
fn the_product_adapter_equals_the_fixture_grid_bit_for_bit() {
    for rate in RATES {
        for (speed, semitones) in CASES {
            let total = rate as usize;
            let src = source(total * 2 + 4096, rate);
            let want = render(rate, speed, semitones, 128, 0);
            for (host_block, odd_first) in
                [(1usize, 0usize), (64, 0), (128, 0), (257, 0), (128, 37)]
            {
                let mut adapter = GridStretcher::new(2, rate, SEED).unwrap();
                adapter
                    .start(0, speed, semitones, |_, _| {
                        // Nothing precedes frame 0, so start() never calls this.
                    })
                    .unwrap();
                let read = |start: u64, out: &mut [&mut [f32]]| {
                    for (channel, slice) in out.iter_mut().enumerate() {
                        for (i, sample) in slice.iter_mut().enumerate() {
                            *sample = src[channel].get(start as usize + i).copied().unwrap_or(0.0);
                        }
                    }
                };
                let mut got = [Vec::new(), Vec::new()];
                let mut done = 0;
                let mut block = if odd_first > 0 { odd_first } else { host_block };
                while done < total {
                    let n = block.min(total - done);
                    let mut l = vec![0.0f32; n];
                    let mut r = vec![0.0f32; n];
                    adapter.render(&mut [&mut l[..], &mut r[..]], read).unwrap();
                    got[0].extend_from_slice(&l);
                    got[1].extend_from_slice(&r);
                    done += n;
                    block = host_block;
                }
                assert_eq!(
                    fnv(&got),
                    fnv(&want),
                    "{rate} Hz speed {speed} {semitones:+} st host {host_block} first {odd_first}"
                );
            }
        }
    }
}
