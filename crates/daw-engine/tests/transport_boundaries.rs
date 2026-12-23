// SPDX-License-Identifier: GPL-3.0-or-later
//! Output around Play, Stop, seek and restart: a previous take plays once,
//! sample for sample, and nothing stale survives a transport boundary.
use daw_engine::{
    AudioGraph, Controller, EngineCommand, GraphBuilder, LaneClip, NodeSpec, RenderEngine, Source,
    StereoFrame, create_engine,
};

const BLOCK: usize = 300;
const LENGTH: u64 = 9_600;
/// 5 ms at 48 kHz: how long a stop may still sound.
const TAIL: usize = 240;

fn graph(frames: std::sync::Arc<[StereoFrame]>) -> AudioGraph {
    let clip = LaneClip {
        frames,
        start_frame: 0,
        end_frame: LENGTH,
        source_offset_frames: 0,
        gain: 1.0,
        fade_in_frames: 0,
        fade_out_frames: 0,
        crossfade_frames: 0,
        crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
        play: daw_engine::ClipPlayback::NORMAL,
    };
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(1, Source::clip_lane(vec![clip])))
        .add_node(NodeSpec::master(9))
        .route(1, 9, 1.0);
    builder.build().unwrap()
}

fn layer(frames: std::sync::Arc<[StereoFrame]>) -> (Controller, RenderEngine) {
    let (controller, mut engine) = create_engine(graph(frames));
    // As the audio driver does.
    engine.soften_transport_cuts();
    (controller, engine)
}

fn sine() -> std::sync::Arc<[StereoFrame]> {
    (0..LENGTH)
        .map(|i| {
            let v = 0.5 * (i as f32 * std::f32::consts::TAU / 48.0).sin();
            StereoFrame { left: v, right: -v }
        })
        .collect()
}

fn render(engine: &mut RenderEngine, blocks: usize) -> Vec<(f32, f32)> {
    let mut out = Vec::with_capacity(blocks * BLOCK);
    let mut block = [0.0_f32; 2 * BLOCK];
    for _ in 0..blocks {
        engine.process_interleaved(&mut block, 2);
        out.extend(block.chunks(2).map(|frame| (frame[0], frame[1])));
    }
    out
}

/// Stop, return to frame zero and play, as a second take does.
fn restart(ui: &mut Controller, engine: &mut RenderEngine, revision: u64) -> Vec<(f32, f32)> {
    ui.immediate(EngineCommand::Stop).unwrap();
    assert!(
        render(engine, 3)[TAIL..]
            .iter()
            .all(|&frame| frame == (0.0, 0.0)),
        "output survived Stop"
    );
    ui.seek_arrangement(0, revision).unwrap();
    ui.immediate(EngineCommand::Play).unwrap();
    render(engine, 40)
}

#[test]
fn a_silent_layer_stays_exactly_silent_across_start_stop_and_seek() {
    let (mut ui, mut engine) = layer(vec![StereoFrame::ZERO; LENGTH as usize].into());
    assert!(render(&mut engine, 2).iter().all(|&f| f == (0.0, 0.0)));
    ui.immediate(EngineCommand::Play).unwrap();
    assert!(render(&mut engine, 5).iter().all(|&f| f == (0.0, 0.0)));
    assert!(
        restart(&mut ui, &mut engine, 1)
            .iter()
            .all(|&f| f == (0.0, 0.0))
    );
}

#[test]
fn a_warm_restart_repeats_the_cold_pass_sample_for_sample() {
    let (mut ui, mut engine) = layer(sine());
    ui.immediate(EngineCommand::Play).unwrap();
    let cold = render(&mut engine, 40);
    assert!(
        cold.iter().any(|&f| f != (0.0, 0.0)),
        "the cold pass was silent"
    );
    // Stop in the middle of the tone, with the graph warm.
    ui.seek_arrangement(0, 1).unwrap();
    render(&mut engine, 7);
    let warm = restart(&mut ui, &mut engine, 2);
    assert_eq!(cold, warm, "a restart changed, added or lost samples");
}

#[test]
fn first_and_last_frame_impulses_play_once_after_every_restart() {
    let mut frames = vec![StereoFrame::ZERO; LENGTH as usize];
    frames[0] = StereoFrame {
        left: 0.5,
        right: 0.5,
    };
    frames[LENGTH as usize - 1] = StereoFrame {
        left: 0.25,
        right: 0.25,
    };
    let (mut ui, mut engine) = layer(frames.into());
    let impulses = |out: &[(f32, f32)]| {
        out.iter()
            .enumerate()
            .filter(|(_, f)| f.0 != 0.0)
            .map(|(i, f)| (i, f.0))
            .collect::<Vec<_>>()
    };
    ui.immediate(EngineCommand::Play).unwrap();
    let cold = impulses(&render(&mut engine, 40));
    assert_eq!(cold.len(), 2, "{cold:?}");
    assert_eq!(cold[1].0 - cold[0].0, LENGTH as usize - 1);
    for revision in 1..=10 {
        assert_eq!(impulses(&restart(&mut ui, &mut engine, revision)), cold);
    }
}

#[test]
fn monitoring_through_stop_and_restart_adds_and_loses_no_sample() {
    // A4: monitoring keeps the engine rendering while stopped. With no input
    // attached, nothing of the previous take may be heard through it.
    let (mut ui, mut engine) = layer(sine());
    ui.immediate(EngineCommand::Play).unwrap();
    let cold = render(&mut engine, 40);
    assert!(
        cold.iter().any(|&f| f != (0.0, 0.0)),
        "the cold pass was silent"
    );
    ui.seek_arrangement(0, 1).unwrap();
    render(&mut engine, 7);
    ui.immediate(EngineCommand::Stop).unwrap();
    ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
    assert!(
        render(&mut engine, 5)[TAIL..]
            .iter()
            .all(|&f| f == (0.0, 0.0)),
        "the old take was heard while monitoring"
    );
    ui.seek_arrangement(0, 2).unwrap();
    ui.immediate(EngineCommand::Play).unwrap();
    assert_eq!(cold, render(&mut engine, 40));
}

/// The largest change between neighbouring samples, across the boundary too.
fn largest_step(before: (f32, f32), after: &[(f32, f32)]) -> f32 {
    std::iter::once(&before)
        .chain(after)
        .zip(after)
        .map(|(a, b)| (a.0 - b.0).abs().max((a.1 - b.1).abs()))
        .fold(0.0, f32::max)
}

/// Play the tone until its sample at the end of a block is a peak.
fn play_to_peak(ui: &mut Controller, engine: &mut RenderEngine) -> (f32, f32) {
    ui.seek_arrangement(13, 1).unwrap();
    ui.immediate(EngineCommand::Play).unwrap();
    let last = *render(engine, 4).last().unwrap();
    assert!(last.0.abs() > 0.45, "not a peak: {last:?}");
    last
}

#[test]
fn stopping_a_loud_tone_leaves_no_step() {
    let (mut ui, mut engine) = layer(sine());
    let last = play_to_peak(&mut ui, &mut engine);
    ui.immediate(EngineCommand::Stop).unwrap();
    let out = render(&mut engine, 3);
    // The tone itself moves by 0.065 a sample; a bare stop would move by 0.5.
    let step = largest_step(last, &out);
    assert!(step < 0.01, "Stop stepped by {step}");
    assert!(out[TAIL..].iter().all(|&f| f == (0.0, 0.0)));
}

#[test]
fn a_stop_overtaken_by_the_monitor_graph_leaves_no_step() {
    // With a MIDI keyboard connected, Stop is followed at once by a graph for
    // monitoring, often inside the same callback.
    let (mut ui, mut engine) = layer(sine());
    let last = play_to_peak(&mut ui, &mut engine);
    ui.immediate(EngineCommand::Stop).unwrap();
    ui.replace_graph(graph(sine())).map_err(|_| ()).unwrap();
    ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
    let out = render(&mut engine, 3);
    let step = largest_step(last, &out);
    assert!(step < 0.01, "Stop stepped by {step}");
    assert!(out[TAIL..].iter().all(|&f| f == (0.0, 0.0)));
}

#[test]
fn a_restart_during_the_tail_keeps_its_first_attack() {
    let mut frames = vec![StereoFrame::ZERO; LENGTH as usize];
    frames[0] = StereoFrame {
        left: 0.25,
        right: 0.25,
    };
    for frame in &mut frames[1_000..] {
        *frame = StereoFrame {
            left: 0.5,
            right: 0.5,
        };
    }
    let (mut ui, mut engine) = layer(frames.into());
    ui.seek_arrangement(2_000, 1).unwrap();
    ui.immediate(EngineCommand::Play).unwrap();
    render(&mut engine, 2);
    // Stop, return and play inside one callback.
    ui.immediate(EngineCommand::Stop).unwrap();
    ui.seek_arrangement(0, 2).unwrap();
    ui.immediate(EngineCommand::Play).unwrap();
    let out = render(&mut engine, 1);
    let attack = out[0].0 - out[1].0;
    assert!((attack - 0.25).abs() < 0.01, "the attack became {attack}");
    assert!(out[TAIL..].iter().all(|&f| f == (0.0, 0.0)));
}

#[test]
fn seeking_never_makes_the_step_larger() {
    // To the same phase, one cycle on: already continuous, so untouched.
    let (mut ui, mut engine) = layer(sine());
    let last = play_to_peak(&mut ui, &mut engine);
    let (mut other, mut reference) = layer(sine());
    let next = 13 + 4 * BLOCK as u64 + 48;
    other.seek_arrangement(next, 1).unwrap();
    other.immediate(EngineCommand::Play).unwrap();
    ui.seek_arrangement(next, 2).unwrap();
    let out = render(&mut engine, 2);
    assert_eq!(out, render(&mut reference, 2));
    assert!(largest_step(last, &out) < 0.07);

    // Past the end of the clip, into silence: carried down like a stop.
    let last = {
        ui.seek_arrangement(13, 3).unwrap();
        *render(&mut engine, 4).last().unwrap()
    };
    ui.seek_arrangement(LENGTH + 100, 4).unwrap();
    let step = largest_step(last, &render(&mut engine, 2));
    assert!(step < 0.01, "the seek stepped by {step}");
}
