// SPDX-License-Identifier: GPL-3.0-or-later
//! Paces the mapped warp renderer at a 48 kHz / 256-frame callback with 16
//! concurrent voices and records callback latency and worker underruns.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_engine::{
    ClipPlayback, GraphBuilder, LaneClipPlacement, LaneClipSource, NodeSpec, Source, StereoFrame,
    WarpMapPoint, WarpMode, WarpParams, WarpPlaybackMap, WarpedLaneClip, create_engine,
    media::{AudioAsset, MediaLoader},
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;
const BLOCK: usize = 256;
const BLOCK_TIME: Duration = Duration::from_nanos(BLOCK as u64 * 1_000_000_000 / RATE as u64);
const WARMUP_BLOCKS: usize = 128;
const MEASURED_BLOCKS: usize = 2_000;
const OUTPUT_FRAMES: u64 = ((WARMUP_BLOCKS + MEASURED_BLOCKS) * BLOCK) as u64;

fn source_sample(index: u64) -> f32 {
    (std::f32::consts::TAU * 220.0 * index as f32 / RATE as f32).sin() * 0.1
}

fn source_frames() -> u64 {
    (OUTPUT_FRAMES * 4).div_ceil(3) + u64::from(RATE)
}

#[test]
fn sixteen_mapped_warps_meet_a_paced_48khz_callback() {
    let source: Arc<[StereoFrame]> = (0..source_frames())
        .map(|index| {
            let sample = source_sample(index);
            StereoFrame {
                left: sample,
                right: sample,
            }
        })
        .collect();
    paced_sixteen_voices("resident", |placement, params, schedule| {
        WarpedLaneClip::new_mapped(
            placement,
            Arc::clone(&source),
            RATE,
            params,
            WarpMode::Realtime,
            0,
            schedule,
        )
    });
}

/// The same paced workload with every voice reading a streamed media cache
/// (disk reads on the warp workers). Unoptimized builds cannot verify the
/// per-block media checksums fast enough for 16 paced voices, so this runs as
/// a release gate (`cargo test --release`).
#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "paced streamed workload needs an optimized build"
)]
fn sixteen_streamed_mapped_warps_meet_a_paced_48khz_callback() {
    let dir = std::env::temp_dir().join(format!("rusty-warp16-stream-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("source.wav");
    let mut wav = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 2,
            sample_rate: RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for index in 0..source_frames() {
        let sample = source_sample(index);
        wav.write_sample(sample).unwrap();
        wav.write_sample(sample).unwrap();
    }
    wav.finalize().unwrap();
    let mut loader = MediaLoader::new(dir.join("cache"), true).with_resident_threshold(0);
    let asset = loader.load(&path, RATE).unwrap();
    let AudioAsset::Streamed(asset) = asset.as_ref() else {
        panic!("expected a streamed asset");
    };
    paced_sixteen_voices("streamed", |placement, params, schedule| {
        WarpedLaneClip::new_streamed(
            placement,
            asset,
            RATE,
            params,
            WarpMode::Realtime,
            0,
            Some(schedule),
        )
    });
    let _ = std::fs::remove_dir_all(dir);
}

fn paced_sixteen_voices(
    label: &str,
    voice: impl Fn(
        LaneClipPlacement,
        WarpParams,
        Arc<WarpPlaybackMap>,
    ) -> std::io::Result<WarpedLaneClip>,
) {
    // Both workloads use the process-wide 16-voice cap; run them one at a time.
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let output_frames = OUTPUT_FRAMES;
    // A dense tempo-ramp schedule exercises the same lookup used by playback.
    let points = (0..=output_frames)
        .step_by(64)
        .map(|output_frame| {
            let phase = output_frame as f64 / output_frames as f64;
            WarpMapPoint {
                output_frame,
                source_frame: ((phase + phase * phase / 3.0) * output_frames as f64).round() as u64,
            }
        })
        .collect();
    let schedule = Arc::new(WarpPlaybackMap::new(points).unwrap());
    let mut builder = GraphBuilder::new(RATE);
    const MASTER: u32 = 17;
    builder.add_node(NodeSpec::master(MASTER));
    let mut underruns = Vec::with_capacity(16);
    for seed in 0..16 {
        let voice = voice(
            LaneClipPlacement {
                start_frame: 0,
                end_frame: output_frames,
                source_offset_frames: 0,
                gain: 1.0 / 16.0,
                fade_in_frames: 0,
                fade_out_frames: 0,
                crossfade_frames: 0,
                crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
                play: ClipPlayback::NORMAL,
            },
            WarpParams {
                speed: 4.0 / 3.0,
                semitones: if cfg!(debug_assertions) { 0.0 } else { -12.0 },
                seed,
                accurate_pitch: !cfg!(debug_assertions),
                tonality_hz: 0.0,
            },
            Arc::clone(&schedule),
        )
        .unwrap();
        underruns.push(voice.underrun_counter());
        let track = seed + 1;
        let source = Source::prepared_clip_lane(vec![LaneClipSource::Warped(Box::new(voice))]);
        builder.add_node(NodeSpec::audio(track, source));
        builder.route(track, MASTER, 1.0);
    }
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller
        .immediate(daw_engine::EngineCommand::Play)
        .unwrap();
    let mut pcm = [0.0_f32; BLOCK * 2];
    let mut peak = 0.0_f32;

    // Let all worker rings establish their measured steady state.
    for _ in 0..WARMUP_BLOCKS {
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
        peak = pcm
            .iter()
            .fold(peak, |maximum, sample| maximum.max(sample.abs()));
        std::thread::sleep(BLOCK_TIME);
    }

    let mut durations = Vec::with_capacity(MEASURED_BLOCKS);
    let mut misses = 0;
    for _ in 0..MEASURED_BLOCKS {
        let start = Instant::now();
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
        peak = pcm
            .iter()
            .fold(peak, |maximum, sample| maximum.max(sample.abs()));
        let elapsed = start.elapsed();
        misses += usize::from(elapsed > BLOCK_TIME);
        durations.push(elapsed.as_nanos());
        if elapsed < BLOCK_TIME {
            std::thread::sleep(BLOCK_TIME - elapsed);
        }
    }
    durations.sort_unstable();
    let p50 = durations[durations.len() / 2];
    let p99 = durations[durations.len() * 99 / 100];
    let max = *durations.last().unwrap();
    let underruns = underruns
        .iter()
        .map(|counter| counter.load(std::sync::atomic::Ordering::Relaxed))
        .sum::<u32>();
    println!(
        "WARP16 source={label} rate={RATE} callback={BLOCK} p50_ns={p50} p99_ns={p99} max_ns={max} deadline_ns={} misses={misses}/{MEASURED_BLOCKS} underruns={underruns}",
        BLOCK_TIME.as_nanos(),
    );
    assert!(peak > 0.001, "warp voices produced no audio");
    assert_eq!(
        underruns, 0,
        "worker underrun during paced 16-voice workload"
    );
}

/// Sixteen Beats clips (one per track) at a paced 48 kHz / 256-frame callback.
/// Beats renders in the callback from slice tables built before publication.
#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "paced Beats workload needs an optimized build"
)]
fn sixteen_beats_voices_meet_a_paced_48khz_callback() {
    use daw_engine::BeatsLaneClip;
    const RATE: u32 = 48_000;
    const BLOCK: usize = 256;
    const BLOCK_TIME: Duration = Duration::from_nanos(BLOCK as u64 * 1_000_000_000 / RATE as u64);
    const MEASURED_BLOCKS: usize = 2_000;

    let output_frames = (MEASURED_BLOCKS * BLOCK) as u64;
    let source: Arc<[StereoFrame]> = (0..output_frames * 2 + u64::from(RATE))
        .map(|index| {
            let age = (index % 6_000) as f32 / RATE as f32;
            let sample = 0.05 * (std::f32::consts::TAU * 220.0 * index as f32 / RATE as f32).sin()
                + 0.5 * (std::f32::consts::TAU * 1_800.0 * age).sin() * (-age * 250.0).exp();
            StereoFrame {
                left: sample,
                right: sample,
            }
        })
        .collect();
    let mut builder = GraphBuilder::new(RATE);
    const MASTER: u32 = 17;
    builder.add_node(NodeSpec::master(MASTER));
    for voice_index in 0..16_u32 {
        // Alternate slow-down (tail loops) and speed-up (cut-slice fades).
        let speed = if voice_index % 2 == 0 { 0.5 } else { 1.5 };
        let voice = BeatsLaneClip::new(
            LaneClipPlacement {
                start_frame: 0,
                end_frame: output_frames,
                source_offset_frames: u64::from(voice_index) * 37,
                gain: 1.0 / 16.0,
                fade_in_frames: 0,
                fade_out_frames: 0,
                crossfade_frames: 0,
                crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
                play: ClipPlayback::NORMAL,
            },
            Arc::clone(&source),
            RATE,
            speed,
            None,
        )
        .unwrap();
        assert!(voice.slices().len() > 10);
        let track = voice_index + 1;
        let source = Source::prepared_clip_lane(vec![LaneClipSource::Beats(Box::new(voice))]);
        builder.add_node(NodeSpec::audio(track, source));
        builder.route(track, MASTER, 1.0);
    }
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller
        .immediate(daw_engine::EngineCommand::Play)
        .unwrap();
    let mut pcm = [0.0_f32; BLOCK * 2];
    let mut peak = 0.0_f32;
    let mut durations = Vec::with_capacity(MEASURED_BLOCKS);
    let mut misses = 0;
    for _ in 0..MEASURED_BLOCKS {
        let start = Instant::now();
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
        peak = pcm
            .iter()
            .fold(peak, |maximum, sample| maximum.max(sample.abs()));
        let elapsed = start.elapsed();
        misses += usize::from(elapsed > BLOCK_TIME);
        durations.push(elapsed.as_nanos());
        if elapsed < BLOCK_TIME {
            std::thread::sleep(BLOCK_TIME - elapsed);
        }
    }
    durations.sort_unstable();
    let p50 = durations[durations.len() / 2];
    let p99 = durations[durations.len() * 99 / 100];
    let max = *durations.last().unwrap();
    println!(
        "BEATS16 rate={RATE} callback={BLOCK} p50_ns={p50} p99_ns={p99} max_ns={max} deadline_ns={} misses={misses}/{MEASURED_BLOCKS}",
        BLOCK_TIME.as_nanos(),
    );
    assert!(peak > 0.001, "Beats voices produced no audio");
    assert!(
        p99 < BLOCK_TIME.as_nanos(),
        "Beats p99 {p99} ns exceeds the {} ns deadline",
        BLOCK_TIME.as_nanos()
    );
}
