// SPDX-License-Identifier: GPL-3.0-or-later
//! Reversed and repitched clips: offline export must equal live playback.

use daw_engine::{
    ClipPlayback, EngineCommand, GraphBuilder, LaneClip, NodeSpec, Source, StereoFrame,
    create_engine, render_offline,
};
use std::sync::Arc;

fn graph() -> daw_engine::AudioGraph {
    let frames: Arc<[StereoFrame]> = (0..20_000)
        .map(|i| StereoFrame {
            left: (i as f32 * 0.031).sin() * 0.7,
            right: (i as f32 * 0.017).cos() * 0.5,
        })
        .collect::<Vec<_>>()
        .into();
    let lane = [
        ClipPlayback::new(true, 1.0),
        ClipPlayback::new(false, 2.0_f64.powf(5.0 / 12.0)),
        ClipPlayback::new(true, 2.0_f64.powf(-3.25 / 12.0)),
    ]
    .iter()
    .enumerate()
    .map(|(i, play)| LaneClip {
        frames: Arc::clone(&frames),
        start_frame: i as u64 * 5_000,
        end_frame: i as u64 * 5_000 + 6_000,
        source_offset_frames: 200,
        gain: 0.9,
        fade_in_frames: 64,
        fade_out_frames: 64,
        play: *play,
        crossfade_frames: 0,
        crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
    })
    .collect();
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(1, Source::clip_lane(lane)))
        .add_node(NodeSpec::master(2))
        .route(1, 2, 1.0);
    builder.build().unwrap()
}

#[test]
fn export_is_sample_identical_to_playback_for_reversed_and_pitched_clips() {
    let total = 16_000_usize;
    let (mut controller, mut engine) = create_engine(graph());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut live = vec![0.0_f32; total * 2];
    for chunk in live.chunks_mut(512 * 2) {
        engine.process_interleaved(chunk, 2);
    }
    let mut exported = Vec::new();
    render_offline(graph(), total as u64, &[], |chunk| {
        exported.extend_from_slice(chunk);
        Ok::<(), ()>(())
    })
    .unwrap();
    assert_eq!(live.len(), exported.len());
    assert!(live.iter().any(|s| s.abs() > 0.1));
    assert_eq!(live, exported);
}
