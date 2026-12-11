// SPDX-License-Identifier: GPL-3.0-or-later
//! Multi-core block rendering must sound exactly like single-core rendering.

use daw_core::{BuiltinEffect, BuiltinEffectKind, SidechainConfig};
use daw_engine::{
    EngineCommand, GraphBuilder, LaneClip, NodeSpec, ScheduledCommand, Source, StereoFrame,
    create_engine, effects::EffectRack, parallel::RenderPool,
};

const MASTER: u32 = 900_000;

fn noise(seed: u32) -> std::sync::Arc<[StereoFrame]> {
    let mut state = seed;
    (0..48_000)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let v = (state >> 9) as f32 / (1 << 23) as f32 - 1.0;
            StereoFrame {
                left: v * 0.2,
                right: -v * 0.1,
            }
        })
        .collect()
}

/// 24 tracks (lanes and synths) into 3 group buses with keyed compressors,
/// a return with a reverb fed by sends, and the master.
fn session_graph() -> daw_engine::AudioGraph {
    let mut b = GraphBuilder::new(48_000);
    let mut eq_comp = vec![
        BuiltinEffect::new(BuiltinEffectKind::Eq8),
        BuiltinEffect::new(BuiltinEffectKind::Compressor),
    ];
    eq_comp[1].threshold_db = -24.0;
    eq_comp[1].ratio = 6.0;
    for group in 0..3_u32 {
        let id = 1_000 + group;
        let mut bus = NodeSpec::returns(id);
        let mut keyed = BuiltinEffect::new(BuiltinEffectKind::Compressor);
        keyed.threshold_db = -30.0;
        keyed.ratio = 8.0;
        keyed.sidechain = Some(SidechainConfig::new(1));
        bus.effects = EffectRack::prepare(&[keyed], 48_000);
        bus.latency_samples = group as usize * 13;
        b.add_node(bus);
        b.route(id, MASTER, 0.8);
    }
    let mut reverb = NodeSpec::returns(2_000);
    reverb.effects = EffectRack::prepare(
        &[BuiltinEffect::new(BuiltinEffectKind::VocalReverb)],
        48_000,
    );
    b.add_node(reverb);
    b.route(2_000, MASTER, 0.5);
    for track in 1..=24_u32 {
        let mut node = if track % 3 == 0 {
            NodeSpec::midi(track)
        } else {
            let clips = (0..6_u64)
                .map(|i| LaneClip {
                    frames: noise(track),
                    start_frame: i * 4_000,
                    end_frame: i * 4_000 + 3_500,
                    source_offset_frames: i * 100,
                    gain: 0.8,
                    fade_in_frames: 32,
                    fade_out_frames: 32,
                    play: daw_engine::ClipPlayback::NORMAL,
                    crossfade_frames: 0,
                    crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
                })
                .collect();
            NodeSpec::audio(track, Source::clip_lane(clips))
        };
        node.effects = EffectRack::prepare(&eq_comp, 48_000);
        node.pan = (track as f32 / 12.0) - 1.0;
        node.gain = 0.3;
        b.add_node(node);
        b.route(track, 1_000 + track % 3, 1.0);
        b.route(track, 2_000, 0.2);
    }
    // Track 1 ducks every group bus.
    for group in 0..3 {
        b.sidechain(1, 1_000 + group);
    }
    b.add_node(NodeSpec::master(MASTER));
    b.build().unwrap()
}

fn render(pool: Option<RenderPool>) -> Vec<f32> {
    let (mut controller, mut engine) = create_engine(session_graph());
    engine.set_render_pool(pool);
    controller.immediate(EngineCommand::Play).unwrap();
    for track in (3..=24_u32).step_by(3) {
        controller
            .immediate(EngineCommand::NoteOn {
                node: track,
                note: 48 + track as u8,
                velocity: 90,
            })
            .unwrap();
    }
    controller
        .schedule(ScheduledCommand {
            at_engine_frame: 5_003,
            command: EngineCommand::SetGain { node: 4, gain: 0.1 },
        })
        .unwrap();
    controller
        .schedule(ScheduledCommand {
            at_engine_frame: 9_001,
            command: EngineCommand::Seek {
                project_frame: 1_234,
            },
        })
        .unwrap();
    let mut out = Vec::new();
    // Uneven callback sizes, as some backends deliver.
    for frames in [256_usize, 100, 512, 37, 1024].iter().cycle().take(40) {
        let mut buffer = vec![0.0_f32; frames * 2];
        engine.process_interleaved(&mut buffer, 2);
        out.extend_from_slice(&buffer);
    }
    out
}

#[test]
fn multi_core_rendering_is_bit_identical_to_single_core() {
    let single = render(None);
    let pool = RenderPool::start(3, false).expect("workers start");
    assert_eq!(pool.workers(), 3);
    let multi = render(Some(pool));
    assert!(single.iter().any(|s| *s != 0.0));
    assert_eq!(single.len(), multi.len());
    let first_difference = single
        .iter()
        .zip(&multi)
        .position(|(a, b)| a.to_bits() != b.to_bits());
    assert_eq!(first_difference, None, "first differing sample");
}

#[test]
fn a_pool_with_no_workers_is_not_started() {
    assert!(RenderPool::start(0, false).is_none());
}
