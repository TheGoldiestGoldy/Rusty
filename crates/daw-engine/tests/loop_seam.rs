// SPDX-License-Identifier: GPL-3.0-or-later
//! The Arrangement loop wrap crossfades audio clips instead of cutting them.
use daw_engine::{
    EngineCommand, GraphBuilder, LaneClip, NodeSpec, Source, StereoFrame, create_engine,
};

/// A 1 kHz sine (48 frames per cycle) in one clip on an audio track, looped
/// so the wrap jumps between two very different points of the wave.
fn render_loop(crossfade: Option<u32>) -> Vec<f32> {
    let wave: std::sync::Arc<[StereoFrame]> = (0..20_000)
        .map(|i| {
            let v = 0.5 * (i as f32 * std::f32::consts::TAU / 48.0).sin();
            StereoFrame { left: v, right: v }
        })
        .collect();
    let clip = LaneClip {
        frames: wave,
        start_frame: 0,
        end_frame: 20_000,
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
    let (mut ui, mut engine) = create_engine(builder.build().unwrap());
    if let Some(frames) = crossfade {
        ui.immediate(EngineCommand::SetLoopCrossfade { frames })
            .unwrap();
    }
    ui.immediate(EngineCommand::SetArrangementLoop {
        start: 2_000,
        end: 5_012,
        enabled: true,
    })
    .unwrap();
    ui.seek_arrangement(1_000, 1).unwrap();
    ui.immediate(EngineCommand::Play).unwrap();
    let mut out = Vec::new();
    let mut block = [0.0_f32; 2 * 300];
    for _ in 0..40 {
        engine.process_interleaved(&mut block, 2);
        out.extend(block.chunks(2).map(|frame| frame[0]));
    }
    out
}

fn largest_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn the_default_crossfade_removes_the_click_at_the_loop_wrap() {
    // The sine itself never moves more than 0.5 * 2π/48 ≈ 0.065 per frame.
    let smooth = render_loop(None);
    assert!(largest_step(&smooth) < 0.08, "{}", largest_step(&smooth));
    let hard = render_loop(Some(0));
    assert!(largest_step(&hard) > 0.5, "{}", largest_step(&hard));
}

#[test]
fn outside_the_fade_window_the_loop_plays_the_clip_unchanged() {
    let smooth = render_loop(None);
    let hard = render_loop(Some(0));
    // 240 frames (5 ms) before each wrap differ; everything else matches.
    let lap = 3_012;
    for (index, (a, b)) in smooth.iter().zip(&hard).enumerate() {
        let project = if index < 4_012 {
            1_000 + index
        } else {
            2_000 + (index - 4_012) % lap
        };
        if project < 5_012 - 240 {
            assert_eq!(a, b, "frame {index}");
        }
    }
}
