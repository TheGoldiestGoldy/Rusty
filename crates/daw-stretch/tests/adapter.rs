// SPDX-License-Identifier: GPL-3.0-or-later
//! Slice 2 tests for `GridStretcher` beyond the bit-identity checks in
//! `golden.rs`: hostile input, allocation on the render path (including the
//! comb-spectrum corner), pre-roll reads, shape errors and the pitch-accuracy
//! record.

use daw_stretch::{GridStretcher, MAX_TRANSPOSE_SEMITONES, StretchError, probe};

fn render_seconds(
    adapter: &mut GridStretcher,
    frames: usize,
    block: usize,
    mut read: impl FnMut(u64, &mut [&mut [f32]]),
) -> [Vec<f32>; 2] {
    let mut out = [Vec::with_capacity(frames), Vec::with_capacity(frames)];
    let mut done = 0;
    while done < frames {
        let n = block.min(frames - done);
        let mut l = vec![0.0f32; n];
        let mut r = vec![0.0f32; n];
        adapter
            .render(&mut [&mut l[..], &mut r[..]], &mut read)
            .unwrap();
        out[0].extend_from_slice(&l);
        out[1].extend_from_slice(&r);
        done += n;
    }
    out
}

fn from_buffer(src: &[Vec<f32>; 2]) -> impl FnMut(u64, &mut [&mut [f32]]) + '_ {
    move |start, out| {
        for (channel, slice) in out.iter_mut().enumerate() {
            for (i, sample) in slice.iter_mut().enumerate() {
                *sample = src[channel].get(start as usize + i).copied().unwrap_or(0.0);
            }
        }
    }
}

fn all_finite(out: &[Vec<f32>; 2]) -> bool {
    out.iter().all(|c| c.iter().all(|v| v.is_finite()))
}

fn tone(frames: usize, rate: u32, hz: f64) -> [Vec<f32>; 2] {
    let one: Vec<f32> = (0..frames)
        .map(|i| (std::f64::consts::TAU * hz * i as f64 / f64::from(rate)).sin() as f32 * 0.5)
        .collect();
    [one.clone(), one]
}

#[test]
fn extreme_pitch_requests_are_clamped_and_never_poison_the_output() {
    let src = tone(48_000 * 3, 48_000, 440.0);
    for semitones in [1.0e9, f32::MAX, f32::MIN, f32::INFINITY, f32::NAN, -1.0e9] {
        let mut adapter = GridStretcher::new(2, 48_000, 1).unwrap();
        adapter.start(0, 1.0, semitones, from_buffer(&src)).unwrap();
        let out = render_seconds(&mut adapter, 48_000, 128, from_buffer(&src));
        assert!(all_finite(&out), "{semitones}");
        assert_eq!(adapter.resets(), 0, "{semitones}");
        let peak = out[0].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak > 0.05 && peak < 4.0, "{semitones}: peak {peak}");
    }
    assert_eq!(MAX_TRANSPOSE_SEMITONES, 24.0);
}

#[test]
fn non_finite_source_samples_become_silence_and_are_counted() {
    let mut src = tone(48_000 * 2, 48_000, 330.0);
    for i in (1000..40_000).step_by(997) {
        src[0][i] = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY][i % 3];
        src[1][i + 1] = f32::NAN;
    }
    let mut adapter = GridStretcher::new(2, 48_000, 1).unwrap();
    adapter.start(0, 1.0, 0.0, from_buffer(&src)).unwrap();
    let out = render_seconds(&mut adapter, 48_000, 100, from_buffer(&src));
    assert!(all_finite(&out));
    assert!(adapter.sanitised_samples() > 0);
    assert_eq!(adapter.resets(), 0);
}

/// Worst cases for the vendored library's per-bin work: a pulse train and an
/// alternating sign signal give a comb or all-bins spectrum (many peaks), and
/// white noise gives a dense random one. None may touch the C++ heap while
/// rendering, at the 1x pitch-only speed and at an off-grid slow speed.
#[test]
fn rendering_never_allocates_even_for_comb_and_noise_spectra() {
    let frames = 48_000 * 2;
    let mut noise = 0x1234_5678u32;
    let mut white = || {
        noise ^= noise << 13;
        noise ^= noise >> 17;
        noise ^= noise << 5;
        (noise as i32 >> 8) as f32 / (1 << 23) as f32
    };
    let comb: Vec<f32> = (0..frames)
        .map(|i| if i % 5 == 0 { 0.9 } else { 0.0 })
        .collect();
    let nyquist: Vec<f32> = (0..frames)
        .map(|i| if i % 2 == 0 { 0.7 } else { -0.7 })
        .collect();
    let hash: Vec<f32> = (0..frames).map(|_| white()).collect();
    for (name, signal) in [("comb", comb), ("nyquist", nyquist), ("noise", hash)] {
        let src = [signal.clone(), signal];
        for (speed, semitones) in [(1.0, 5.0), (0.7, -3.0), (1.6, 0.0)] {
            let mut adapter = GridStretcher::new(2, 48_000, 1).unwrap();
            adapter
                .start(0, speed, semitones, from_buffer(&src))
                .unwrap();
            let mut l = vec![0.0f32; 128];
            let mut r = vec![0.0f32; 128];
            let mut reader = from_buffer(&src);
            let calls = probe::count_cpp_heap_calls(|| {
                for _ in 0..200 {
                    adapter
                        .render(&mut [&mut l[..], &mut r[..]], &mut reader)
                        .unwrap();
                }
            });
            assert_eq!(calls, 0, "{name} speed {speed}");
            assert!(l.iter().chain(&r).all(|v| v.is_finite()), "{name}");
        }
    }
}

#[test]
fn start_reads_only_real_preroll_and_never_before_frame_zero() {
    let src = tone(48_000, 48_000, 200.0);
    let preroll = GridStretcher::new(2, 48_000, 1).unwrap();
    let want = preroll.input_latency() + preroll.output_latency();
    assert!(want > 0);
    let mut adapter = GridStretcher::new(2, 48_000, 1).unwrap();
    let mut calls: Vec<(u64, usize)> = Vec::new();
    adapter
        .start(0, 1.0, 0.0, |s, o: &mut [&mut [f32]]| {
            calls.push((s, o[0].len()))
        })
        .unwrap();
    assert!(calls.is_empty(), "frame 0 has no pre-roll to read");
    adapter
        .start(100, 1.0, 0.0, |s, o: &mut [&mut [f32]]| {
            calls.push((s, o[0].len()))
        })
        .unwrap();
    assert_eq!(calls, vec![(0, 100)], "pre-roll is clipped at frame 0");
    calls.clear();
    adapter
        .start(20_000, 1.0, 0.0, |s, o: &mut [&mut [f32]]| {
            calls.push((s, o[0].len()))
        })
        .unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].0 + calls[0].1 as u64,
        20_000,
        "pre-roll ends at the start frame"
    );
    assert_eq!(adapter.source_position(), 20_000);
    // A start inside the clip renders finite audio from the right place.
    let out = render_seconds(&mut adapter, 4800, 128, from_buffer(&src));
    assert!(all_finite(&out));
    assert!(adapter.source_position() > 20_000 + 4000);
}

/// A restart must reproduce a fresh adapter bit for bit at every speed. Below
/// 0.5x the library draws phases from a seeded generator whose position `reset`
/// alone would keep; the fractional speeds leave a non-zero carry after the
/// first run, which a restart must also clear.
#[test]
fn restarting_gives_the_same_bits_as_a_fresh_adapter_at_every_speed() {
    let src = tone(48_000 * 3, 48_000, 523.0);
    for speed in [0.25, 0.3, 0.45, 0.49, 0.5, 0.8, 1.0, 1.37, 2.5] {
        for semitones in [0.0f32, 2.0] {
            let mut fresh = GridStretcher::new(2, 48_000, 9).unwrap();
            fresh.start(0, speed, semitones, from_buffer(&src)).unwrap();
            let want = render_seconds(&mut fresh, 30_000, 128, from_buffer(&src));

            let mut used = GridStretcher::new(2, 48_000, 9).unwrap();
            used.start(0, speed, semitones, from_buffer(&src)).unwrap();
            // 7_777 frames is not a multiple of 64, so a fractional carry and
            // a mid-FIFO state are left behind.
            let _ = render_seconds(&mut used, 7_777, 33, from_buffer(&src));
            used.start(0, speed, semitones, from_buffer(&src)).unwrap();
            let got = render_seconds(&mut used, 30_000, 257, from_buffer(&src));
            assert_eq!(want[0], got[0], "speed {speed} {semitones:+} st");
            assert_eq!(want[1], got[1], "speed {speed} {semitones:+} st");
            assert_eq!(used.quantum_index(), fresh.quantum_index());
            assert_eq!(used.source_position(), fresh.source_position());
        }
    }
}

/// Finite but huge source samples overflow the analysis and poison the
/// algorithm state. The adapter must notice, count it, keep the mix finite,
/// stay off the C++ heap while doing so, and recover to normal audio.
#[test]
fn poisoned_algorithm_state_is_detected_reset_and_recovers() {
    let rate = 48_000u32;
    let mut src = tone(rate as usize * 3, rate, 330.0);
    for (i, value) in src[0][20_000..21_000].iter_mut().enumerate() {
        *value = if i % 2 == 0 { 3.0e38 } else { -3.0e38 };
    }
    let burst = src[0][20_000..21_000].to_vec();
    src[1][20_000..21_000].copy_from_slice(&burst);
    let mut adapter = GridStretcher::new(2, rate, 1).unwrap();
    adapter.start(0, 1.0, 0.0, from_buffer(&src)).unwrap();
    let mut out = [Vec::new(), Vec::new()];
    let mut reader = from_buffer(&src);
    let calls = probe::count_cpp_heap_calls(|| {
        let mut l = vec![0.0f32; 128];
        let mut r = vec![0.0f32; 128];
        for _ in 0..(rate as usize * 2 / 128) {
            adapter
                .render(&mut [&mut l[..], &mut r[..]], &mut reader)
                .unwrap();
            out[0].extend_from_slice(&l);
            out[1].extend_from_slice(&r);
        }
    });
    assert_eq!(calls, 0, "the reset path must not allocate");
    assert!(adapter.resets() > 0, "the overflow was not noticed");
    assert!(all_finite(&out));
    assert!(out[0].iter().all(|v| v.abs() <= 1.0e6));
    // After the burst has passed through, normal audio is back.
    let tail = &out[0][out[0].len() - 8_000..];
    let peak = tail.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(peak > 0.1 && peak < 2.0, "no recovery: peak {peak}");
}

#[test]
fn bad_shapes_are_errors() {
    let mut adapter = GridStretcher::new(2, 48_000, 1).unwrap();
    adapter
        .start(0, 1.0, 0.0, |_: u64, _: &mut [&mut [f32]]| {})
        .unwrap();
    let mut a = [0.0f32; 8];
    let mut b = [0.0f32; 7];
    let none = |_: u64, _: &mut [&mut [f32]]| {};
    assert_eq!(
        adapter.render(&mut [&mut a[..], &mut b[..]], none),
        Err(StretchError::Shape)
    );
    assert_eq!(
        adapter.render(&mut [&mut a[..]], none),
        Err(StretchError::Shape)
    );
    let mut mono = GridStretcher::new(1, 44_100, 1).unwrap();
    mono.start(0, 1.0, 0.0, |_: u64, _: &mut [&mut [f32]]| {})
        .unwrap();
    let mut m = [0.0f32; 300];
    assert!(mono.render(&mut [&mut m[..]], none).is_ok());
    // Out-of-range speed is clamped, not an error.
    let mut slow = GridStretcher::new(2, 48_000, 1).unwrap();
    slow.start(0, f64::NAN, 0.0, |_: u64, _: &mut [&mut [f32]]| {})
        .unwrap();
    slow.start(0, 1.0e9, 0.0, |_: u64, _: &mut [&mut [f32]]| {})
        .unwrap();
    slow.start(0, f64::INFINITY, 0.0, |_: u64, _: &mut [&mut [f32]]| {})
        .unwrap();
    let mut x = [0.0f32; 64];
    let mut y = [0.0f32; 64];
    slow.render(&mut [&mut x[..], &mut y[..]], none).unwrap();
    assert!(
        slow.source_position() <= 64 * 4 + 1,
        "speed was clamped to 4x"
    );
}

/// Estimates the frequency of a clean tone from interpolated rising zero
/// crossings between `skip` and the end.
fn measured_hz(samples: &[f32], rate: u32, skip: usize) -> f64 {
    let mut crossings = Vec::new();
    for i in skip + 1..samples.len() {
        if samples[i - 1] <= 0.0 && samples[i] > 0.0 {
            let frac = f64::from(-samples[i - 1]) / f64::from(samples[i] - samples[i - 1]);
            crossings.push((i - 1) as f64 + frac);
        }
    }
    assert!(crossings.len() > 20, "too few cycles: {}", crossings.len());
    let cycles = (crossings.len() - 1) as f64;
    cycles * f64::from(rate) / (crossings[crossings.len() - 1] - crossings[0])
}

/// Pitch accuracy record for the owner decision (brief 240 qualification).
/// The bar is 5 cents. The qualification harness measured up to 6.9 cents at
/// -12 st; this zero-crossing estimator measures +6.56 cents at -12 st (48 and
/// 96 kHz) and +5.46 cents at -7 st (44.1 kHz). This test does NOT claim the
/// bar is met: it pins the known state so a regression fails. Tighten
/// `KNOWN_WORST_CENTS` (or assert the bar) when the owner decides.
#[test]
fn pitch_accuracy_is_recorded_against_the_five_cent_bar() {
    const BAR_CENTS: f64 = 5.0;
    const KNOWN_WORST_CENTS: f64 = 7.0;
    let mut worst = 0.0f64;
    let mut over_bar = Vec::new();
    for rate in [44_100u32, 48_000, 96_000] {
        let src = tone(rate as usize * 5, rate, 440.0);
        for semitones in [-12.0f32, -7.0, -3.0, 3.0, 7.0, 12.0] {
            let mut adapter = GridStretcher::new(2, rate, 1).unwrap();
            adapter.start(0, 1.0, semitones, from_buffer(&src)).unwrap();
            let out = render_seconds(&mut adapter, rate as usize * 3, 128, from_buffer(&src));
            let want = 440.0 * 2f64.powf(f64::from(semitones) / 12.0);
            let got = measured_hz(&out[0], rate, rate as usize / 2);
            let cents = 1200.0 * (got / want).log2();
            println!("{rate} Hz {semitones:+} st: {want:.2} -> {got:.2} Hz, {cents:+.2} cents");
            worst = worst.max(cents.abs());
            if cents.abs() > BAR_CENTS {
                over_bar.push(format!("{rate} {semitones:+}: {cents:+.2}"));
            }
        }
    }
    println!("worst {worst:.2} cents; over the 5-cent bar: {over_bar:?}");
    assert!(
        worst <= KNOWN_WORST_CENTS,
        "pitch accuracy regressed: {worst:.2} cents"
    );
}
