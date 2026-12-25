// SPDX-License-Identifier: GPL-3.0-or-later
//! Seeks during playback into and near stretched clips.

use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use daw_engine::{
    ClipPlayback, LaneClipPlacement, LaneClipSource, RenderEngine, WarpMode, WarpParams,
    WarpedLaneClip,
};

use super::*;

fn voice(start_frame: u64) -> WarpedLaneClip {
    let source: Arc<[StereoFrame]> = (0..90_000)
        .map(|i| {
            let v = (std::f32::consts::TAU * 330.0 * i as f32 / 48_000.0).sin() * 0.4;
            StereoFrame { left: v, right: v }
        })
        .collect();
    WarpedLaneClip::new(
        LaneClipPlacement {
            start_frame,
            end_frame: start_frame + 60_000,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            play: ClipPlayback::NORMAL,
            crossfade_frames: 0,
            crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
        },
        source,
        48_000,
        WarpParams {
            speed: 1.0,
            semitones: 4.0,
            seed: 5,
            accurate_pitch: false,
            tonality_hz: 0.0,
        },
        WarpMode::Realtime,
        0,
    )
    .unwrap()
}

fn engine_with(voices: Vec<WarpedLaneClip>) -> (daw_engine::engine::Controller, RenderEngine) {
    let lane = Source::prepared_clip_lane(
        voices
            .into_iter()
            .map(|voice| LaneClipSource::Warped(Box::new(voice)))
            .collect(),
    );
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(1, lane))
        .add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    create_engine(builder.build().unwrap())
}

/// Plays two stretched clips and jumps into one, then to just before the
/// other, then into one while stopped. No jump may allocate or leave a gap.
#[test]
fn seeking_into_or_just_before_a_warped_clip_leaves_no_gap() {
    let (first, second) = (voice(0), voice(100_000));
    let counters = [first.underrun_counter(), second.underrun_counter()];
    let underruns = || -> u32 { counters.iter().map(|c| c.load(Ordering::Relaxed)).sum() };
    let (mut controller, mut engine) = engine_with(vec![first, second]);
    let mut pcm = [0.0; 256];
    // Slower than real time, so a busy test machine does not fail the worker.
    let mut play = |engine: &mut RenderEngine, blocks: usize| {
        for _ in 0..blocks {
            assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
            std::thread::sleep(Duration::from_millis(10));
        }
        pcm.iter().any(|sample| sample.abs() > 0.01)
    };
    controller.immediate(EngineCommand::Play).unwrap();
    assert!(play(&mut engine, 8));
    let mut gaps = Vec::new();
    for (revision, target) in [30_000, 100_000 - 64, 130_000, 12_000]
        .into_iter()
        .enumerate()
    {
        let before = underruns();
        controller
            .seek_arrangement(target, revision as u64 + 1)
            .unwrap();
        assert!(play(&mut engine, 80), "no audio after the seek to {target}");
        let frame = engine.project_frame();
        assert!(
            (target..=target + 80 * 128).contains(&frame),
            "the seek to {target} never landed: {frame}"
        );
        gaps.push((target, underruns() - before));
    }
    // Stopped: the clip gets ready while nothing plays.
    controller.immediate(EngineCommand::Stop).unwrap();
    controller.seek_arrangement(40_000, 9).unwrap();
    play(&mut engine, 40);
    let before = underruns();
    controller.immediate(EngineCommand::Play).unwrap();
    assert!(play(&mut engine, 8));
    gaps.push((40_000, underruns() - before));
    assert!(
        gaps.iter().all(|&(_, silent)| silent == 0),
        "silent frames after each seek: {gaps:?}"
    );
}

/// The wait for a clip is bounded, and any later command ends it at once, so a
/// seek can neither get lost nor delay a stop.
#[test]
fn a_waiting_seek_is_bounded_and_keeps_command_order() {
    let (mut controller, mut engine) = engine_with(vec![voice(0)]);
    let mut pcm = [0.0; 256];
    let mut block = |engine: &mut RenderEngine| {
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
    };
    controller.immediate(EngineCommand::Play).unwrap();
    block(&mut engine);
    // Blocks run far faster than real time here, so the limit may be reached.
    controller.seek_arrangement(30_000, 1).unwrap();
    let mut blocks = 0;
    while engine.project_frame() < 30_000 {
        block(&mut engine);
        blocks += 1;
        assert!(blocks <= 4_800 / 128 + 2, "the seek waited past its limit");
    }
    // The newer of two seeks wins, and Stop applies after it without waiting.
    controller.seek_arrangement(20_000, 2).unwrap();
    controller.seek_arrangement(45_000, 3).unwrap();
    controller.immediate(EngineCommand::Stop).unwrap();
    block(&mut engine);
    assert!(!engine.playing());
    assert_eq!(engine.project_frame(), 45_000);
}

/// A seek just before the loop end must not take the prepared loop entry: the
/// loop wraps while the seek waits, and both have to be seamless.
#[test]
fn a_loop_wrap_while_a_seek_waits_leaves_no_gap() {
    seek_near_a_loop_wrap(32_000, 39_040);
}

/// The same with the loop end exactly on a callback boundary. The next callback
/// then starts at the loop start, before the clip has jumped there.
#[test]
fn a_loop_wrap_on_a_callback_boundary_leaves_no_gap() {
    seek_near_a_loop_wrap(39_872 - 61 * 128, 39_872);
}

/// The seek arrives only after such a wrap.
#[test]
fn a_seek_arriving_right_after_an_aligned_loop_wrap_leaves_no_gap() {
    seek_near_a_loop_wrap(39_872 - 61 * 128, 10_000);
}

/// Plays a 10,000 to 40,000 loop from `from` and seeks to 20,000 when a
/// callback has ended at `seek_at`.
fn seek_near_a_loop_wrap(from: u64, seek_at: u64) {
    let voice = voice(0);
    let underruns = voice.underrun_counter();
    let (mut controller, mut engine) = engine_with(vec![voice]);
    let mut pcm = [0.0; 256];
    let mut play = |engine: &mut RenderEngine, pause_ms: u64| {
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
        std::thread::sleep(Duration::from_millis(pause_ms));
        engine.project_frame()
    };
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: 10_000,
            end: 40_000,
            enabled: true,
        })
        .unwrap();
    controller.seek_arrangement(from, 1).unwrap();
    play(&mut engine, 500);
    controller.immediate(EngineCommand::Play).unwrap();
    let mut blocks = 0;
    while play(&mut engine, 10) != seek_at {
        blocks += 1;
        assert!(blocks < 100, "never reached {seek_at}");
    }
    let before = underruns.load(Ordering::Relaxed);

    controller.seek_arrangement(20_000, 2).unwrap();
    // No pause, so the loop wraps before the clip can be ready at the target.
    let mut wrapped = false;
    for _ in 0..9 {
        wrapped |= (10_000..12_000).contains(&play(&mut engine, 0));
    }
    assert!(wrapped, "the loop did not wrap while the seek waited");
    let mut frame = 0;
    for _ in 0..60 {
        frame = play(&mut engine, 10);
    }
    assert!((20_000..30_000).contains(&frame), "seek lost: {frame}");
    assert_eq!(underruns.load(Ordering::Relaxed), before);
}

/// Takes, Session launches and the trace stop do not travel in the command
/// queue. They still have to see the position of a seek sent before them.
#[test]
fn takes_and_launches_see_the_position_of_a_waiting_seek() {
    use daw_engine::{session::SessionLaunch, track_capture::TrackCapture};

    let playing_late = || {
        let (mut controller, mut engine) = engine_with(vec![voice(0)]);
        controller.seek_arrangement(40_000, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut pcm = [0.0; 256];
        engine.process_interleaved(&mut pcm, 2);
        assert_eq!(engine.project_frame(), 40_128);
        controller.seek_arrangement(1_000, 2).unwrap();
        (controller, engine, pcm)
    };

    let (mut controller, mut engine, mut pcm) = playing_late();
    let (take, _frames, _status) = TrackCapture::new(2, false, 1024);
    controller
        .begin_track_capture(take, 1, 1_500, None)
        .unwrap();
    assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
    let rejected = &controller.telemetry().session_recording_rejected;
    assert_eq!(rejected.load(Ordering::Acquire), 0, "the take was rejected");
    assert_eq!(engine.project_frame(), 1_128);

    let (mut controller, mut engine, mut pcm) = playing_late();
    controller.launch_session(SessionLaunch::new(0)).unwrap();
    assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
    assert_eq!(engine.project_frame(), 1_128, "the launch came first");

    let (mut controller, mut engine, mut pcm) = playing_late();
    controller.stop_session_capture(1);
    assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
    assert!(!engine.playing());
    assert_eq!(engine.project_frame(), 1_000, "the stop came first");
}
