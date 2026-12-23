// SPDX-License-Identifier: GPL-3.0-or-later
//! Output around Play, Stop, seek and restart: a previous take plays once,
//! sample for sample, and nothing stale survives a transport boundary.
use daw_engine::{
    Controller, EngineCommand, GraphBuilder, LaneClip, NodeSpec, RenderEngine, Source, StereoFrame,
    create_engine,
};

const BLOCK: usize = 300;
const LENGTH: u64 = 9_600;

fn layer(frames: std::sync::Arc<[StereoFrame]>) -> (Controller, RenderEngine) {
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
    create_engine(builder.build().unwrap())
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
        render(engine, 3).iter().all(|&frame| frame == (0.0, 0.0)),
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
        render(&mut engine, 5).iter().all(|&f| f == (0.0, 0.0)),
        "the old take was heard while monitoring"
    );
    ui.seek_arrangement(0, 2).unwrap();
    ui.immediate(EngineCommand::Play).unwrap();
    assert_eq!(cold, render(&mut engine, 40));
}
