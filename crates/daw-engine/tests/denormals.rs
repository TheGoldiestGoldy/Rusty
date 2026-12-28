// SPDX-License-Identifier: GPL-3.0-or-later
//! Silence after sound must not leave filters running on denormal numbers,
//! which cost the processor many times more than ordinary ones.

use daw_core::{BuiltinEffect, BuiltinEffectKind};
use daw_engine::{
    EngineCommand, GraphBuilder, LaneClip, NodeSpec, Source, StereoFrame, create_engine,
    effects::EffectRack, parallel::RenderPool,
};

const MASTER: u32 = 900_000;

/// Six EQ'd tracks that play a tenth of a second and then stay silent.
fn render_into_silence(pool: Option<RenderPool>) -> Vec<f32> {
    let burst: std::sync::Arc<[StereoFrame]> = (0..4_800)
        .map(|i| {
            let v = (i as f32 * 0.05).sin() * 0.3;
            StereoFrame { left: v, right: -v }
        })
        .collect();
    let mut graph = GraphBuilder::new(48_000);
    for track in 1..=6 {
        let mut node = NodeSpec::audio(
            track,
            Source::clip_lane(vec![LaneClip {
                frames: burst.clone(),
                start_frame: 0,
                end_frame: 4_800,
                source_offset_frames: 0,
                gain: 1.0,
                fade_in_frames: 0,
                fade_out_frames: 0,
                play: daw_engine::ClipPlayback::NORMAL,
                crossfade_frames: 0,
                crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
            }]),
        );
        let mut eq = BuiltinEffect::new(BuiltinEffectKind::Eq3);
        for (band, gain_db) in [6.0, -5.0, 3.0].into_iter().enumerate() {
            assert!(eq.set_param_value(band as u16, gain_db));
        }
        node.effects = EffectRack::prepare(&[eq], 48_000);
        graph.add_node(node);
        graph.route(track, MASTER, 0.5);
    }
    graph.add_node(NodeSpec::master(MASTER));
    let (mut controller, mut engine) = create_engine(graph.build().unwrap());
    engine.set_render_pool(pool);
    controller.immediate(EngineCommand::Play).unwrap();
    let mut out = vec![0.0_f32; 48_000 * 2 * 2];
    for block in out.chunks_mut(512) {
        engine.process_interleaved(block, 2);
    }
    out
}

#[test]
fn a_tail_ends_in_silence_and_not_in_denormals() {
    for workers in [0, 3] {
        let out = render_into_silence(RenderPool::start(workers, false));
        assert!(out[..9_600].iter().any(|s| s.abs() > 0.1), "nothing played");
        let denormal = out.iter().filter(|s| s.is_subnormal()).count();
        assert_eq!(denormal, 0, "{workers} workers");
    }
}
