// SPDX-License-Identifier: GPL-3.0-or-later
//! Live graph swaps: edits while playing keep the transport running.
use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_engine::{
    EngineCommand, GraphBuilder, NodeSpec, Source, create_engine, engine::LIVE_SWAP_FADE_FRAMES,
};
use std::sync::{Arc, atomic::Ordering};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

fn tone_graph(gain: f32) -> daw_engine::AudioGraph {
    let mut builder = GraphBuilder::new(48_000);
    let mut node = NodeSpec::audio(
        1,
        Source::Tone {
            frequency_hz: 220.0,
            phase: 0.0,
        },
    );
    node.gain = gain;
    builder.add_node(node).add_node(NodeSpec::master(9));
    builder.route(1, 9, 1.0);
    builder.build().unwrap()
}

#[test]
fn a_live_swap_keeps_playing_rebases_the_timeline_and_crossfades() {
    let (mut controller, mut engine) = create_engine(tone_graph(0.5));
    controller.immediate(EngineCommand::Play).unwrap();
    let mut block = [0.0_f32; 256];
    for _ in 0..20 {
        engine.process_interleaved(&mut block, 2);
    }
    let before = controller.telemetry().project_frame.load(Ordering::Relaxed);
    // The new graph is the same tone at a different level, as after a
    // fader-free edit such as adding an effect.
    assert!(controller.replace_graph_live(tone_graph(0.25), 7).is_ok());
    let mut out = Vec::new();
    for _ in 0..8 {
        engine.process_interleaved(&mut block, 2);
        out.extend(block.chunks(2).map(|frame| frame[0]));
    }
    let telemetry = controller.telemetry();
    let after = telemetry.project_frame.load(Ordering::Relaxed);
    assert_eq!(after, before + 8 * 128, "the transport kept going");
    assert_eq!(
        telemetry.arrangement_seek_revision.load(Ordering::Acquire),
        7
    );
    assert_eq!(telemetry.live_swap_frame.load(Ordering::Relaxed), before);
    assert_eq!(telemetry.timeline_frame.load(Ordering::Relaxed), after);
    // No step: neighbouring samples never jump by more than the tone itself.
    let max_step = 2.0 * std::f32::consts::PI * 220.0 / 48_000.0 * 0.5 + 1e-3;
    for pair in out.windows(2) {
        assert!((pair[1] - pair[0]).abs() <= max_step, "jump {pair:?}");
    }
    // After the fade the old graph comes back to the control thread.
    assert!(out.len() > LIVE_SWAP_FADE_FRAMES as usize);
    assert_eq!(controller.collect_retired(), 1);
}

#[test]
fn swap_fade_matches_frame_render_with_a_lent_source_and_changed_aux_pairs() {
    use daw_core::{BuiltinEffect, BuiltinEffectKind, CrossfadeCurve};
    use daw_engine::{
        ClipPlayback, LaneClip, ScheduledCommand, StereoFrame, effects::EffectRack,
        parallel::RenderPool,
    };
    use std::sync::Arc;

    const CHANNELS: usize = 6;
    const WARM: usize = 1024;
    /// Two clips that overlap from before the swap until after its fade.
    fn overlap(recording: &Arc<[StereoFrame]>, crossfade_curve: CrossfadeCurve) -> Source {
        let clip = |start_frame, end_frame, crossfade_frames| LaneClip {
            frames: Arc::clone(recording),
            start_frame,
            end_frame,
            source_offset_frames: start_frame / 3,
            gain: 0.4,
            fade_in_frames: 0,
            fade_out_frames: 0,
            crossfade_frames,
            crossfade_curve,
            play: ClipPlayback::NORMAL,
        };
        Source::clip_lane(vec![clip(0, 1_500, 0), clip(700, 2_000, u64::MAX)])
    }
    fn graph(before: bool, recording: &Arc<[StereoFrame]>) -> daw_engine::AudioGraph {
        let mut builder = GraphBuilder::new(48_000);
        let mut tone = NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 211.0,
                phase: 0.0,
            },
        );
        tone.state_key = 3; // The running oscillator must lend the old graph its phase.
        tone.pan = 0.3;
        let mut aux = NodeSpec::returns(if before { 2 } else { 3 });
        aux.gain = if before { 0.8 } else { 0.35 };
        aux.latency_samples = if before { 11 } else { 17 };
        builder.add_hardware_output(if before { 1 } else { 2 }, aux.id);
        let mut master = NodeSpec::master(9);
        master.effects = EffectRack::prepare(
            &[BuiltinEffect::new(if before {
                BuiltinEffectKind::VocalReverb
            } else {
                BuiltinEffectKind::Filter
            })],
            48_000,
        );
        // One lane keeps its clips and is lent to the old graph. The other's
        // crossfade is edited, so each graph plays its own.
        let edited = if before {
            CrossfadeCurve::EqualPower
        } else {
            CrossfadeCurve::Linear
        };
        for (id, curve) in [(4, CrossfadeCurve::EqualPower), (5, edited)] {
            builder.add_node(NodeSpec::audio(id, overlap(recording, curve)));
            builder.route(id, 9, 0.6);
        }
        builder.route(1, aux.id, 0.55).route(1, 9, 0.7);
        builder.add_node(tone).add_node(aux).add_node(master);
        builder.build().unwrap()
    }
    let recording: Arc<[StereoFrame]> = (0..3_000)
        .map(|frame| StereoFrame {
            left: (frame as f32 * 0.05).sin(),
            right: (frame as f32 * 0.03).cos(),
        })
        .collect();
    let render = |size, workers| {
        let (mut control, mut engine) = create_engine(graph(true, &recording));
        engine.set_render_pool(RenderPool::start(workers, false));
        control.immediate(EngineCommand::Play).unwrap();
        for audio in [0.0; WARM * CHANNELS].chunks_mut(size * CHANNELS) {
            assert_no_alloc(|| engine.process_interleaved(audio, CHANNELS));
        }
        let edited = graph(false, &recording);
        assert!(control.replace_graph_live(edited, 1).is_ok());
        control
            .schedule(ScheduledCommand {
                at_engine_frame: WARM as u64 + 73,
                command: EngineCommand::SetMasterMonitor {
                    before: true,
                    gain_db: -6.0,
                    mono: true,
                },
            })
            .unwrap();
        let mut output = vec![0.0; 512 * CHANNELS];
        for audio in output.chunks_mut(size * CHANNELS) {
            assert_no_alloc(|| engine.process_interleaved(audio, CHANNELS));
        }
        assert_eq!(control.collect_retired(), 1);
        output
    };
    let frame = render(1, 0);
    let fade = LIVE_SWAP_FADE_FRAMES as usize * CHANNELS;
    assert!(
        frame[..fade]
            .chunks_exact(CHANNELS)
            .any(|s| s[2] != 0.0 && s[4] != 0.0)
    );
    assert!(
        frame[fade..]
            .chunks_exact(CHANNELS)
            .all(|s| s[2] == 0.0 && s[3] == 0.0)
    );
    for (size, workers) in [(31, 0), (128, 0), (300, 3)] {
        let block = render(size, workers);
        let difference = frame
            .iter()
            .zip(block)
            .position(|(a, b)| a.to_bits() != b.to_bits());
        assert_eq!(difference, None, "callback {size}, {workers} workers");
    }
}

#[test]
fn commands_queued_before_a_live_swap_still_apply() {
    let (mut controller, mut engine) = create_engine(tone_graph(0.5));
    controller.immediate(EngineCommand::Play).unwrap();
    let mut block = [0.0_f32; 256];
    engine.process_interleaved(&mut block, 2);
    assert!(controller.replace_graph_live(tone_graph(0.5), 1).is_ok());
    controller
        .immediate(EngineCommand::SetGain { node: 1, gain: 0.0 })
        .unwrap();
    for _ in 0..4 {
        engine.process_interleaved(&mut block, 2);
    }
    assert!(
        block.iter().all(|s| s.abs() < 1e-6),
        "gain command reached the new graph"
    );
}

/// Play and then an edit, before the sound card asks for the first block: the
/// engine takes the new graph first and the older seek after it.
#[test]
fn an_older_seek_does_not_take_back_the_revision_of_a_live_swap() {
    let (mut controller, mut engine) = create_engine(tone_graph(0.5));
    controller.seek_arrangement(4_800, 1).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    assert!(controller.replace_graph_live(tone_graph(0.25), 2).is_ok());
    let mut block = [0.0_f32; 256];
    engine.process_interleaved(&mut block, 2);
    let telemetry = controller.telemetry();
    // The app shows a standing playhead until this arrives.
    let revision = telemetry.arrangement_seek_revision.load(Ordering::Acquire);
    assert_eq!(revision, 2);
    // And then goes on from here.
    assert_eq!(telemetry.live_swap_frame.load(Ordering::Relaxed), 4_800);
    assert_eq!(telemetry.project_frame.load(Ordering::Relaxed), 4_928);
}

/// The other way round: an edit during the crossfade of the one before it has to
/// wait, and a seek made after it goes first.
#[test]
fn a_live_swap_that_waited_does_not_take_back_the_revision_of_a_newer_seek() {
    let (mut controller, mut engine) = create_engine(tone_graph(0.5));
    controller.immediate(EngineCommand::Play).unwrap();
    let mut block = [0.0_f32; 64];
    engine.process_interleaved(&mut block, 2);
    assert!(controller.replace_graph_live(tone_graph(0.25), 1).is_ok());
    engine.process_interleaved(&mut block, 2);
    assert!(controller.replace_graph_live(tone_graph(0.5), 2).is_ok());
    controller.seek_arrangement(4_800, 3).unwrap();
    let telemetry = Arc::clone(controller.telemetry());
    let revision = || telemetry.arrangement_seek_revision.load(Ordering::Acquire);
    engine.process_interleaved(&mut block, 2);
    assert_eq!(telemetry.graph_swaps.load(Ordering::Relaxed), 1);
    assert_eq!(revision(), 3);
    for _ in 0..2 * LIVE_SWAP_FADE_FRAMES / 32 {
        engine.process_interleaved(&mut block, 2);
    }
    assert_eq!(telemetry.graph_swaps.load(Ordering::Relaxed), 2);
    assert_eq!(revision(), 3);
}

#[test]
fn native_lane_removed_by_live_graph_swap_falls_back_to_manual() {
    use daw_core::{BuiltinEffect, BuiltinEffectKind, EffectParam};
    use daw_engine::{
        ArrangementSchedule, ArrangementSequencer, AutomationCurve, AutomationParam,
        effects::EffectRack,
    };

    for (kind, param) in [
        (BuiltinEffectKind::Filter, EffectParam::Cutoff),
        (BuiltinEffectKind::Filter, EffectParam::Resonance),
        (BuiltinEffectKind::Bitcrusher, EffectParam::Wet),
    ] {
        let mut effect = BuiltinEffect::new(kind);
        // Make each parameter audible on a 220 Hz tone, as the Arrangement
        // regression does: resonance only shows near the corner, and a
        // 16-bit crush is close enough to dry to hide the wet mix.
        if param == EffectParam::Resonance {
            effect.beat.cutoff_hz = 220.0;
            effect.beat.slope_24 = false;
        }
        if param == EffectParam::Wet {
            effect.beat.bits = 1.0;
        }
        let graph = |lane: bool, revision: u64| {
            let mut builder = GraphBuilder::new(48_000);
            let mut node = NodeSpec::audio(
                1,
                Source::Tone {
                    frequency_hz: 220.0,
                    phase: 0.0,
                },
            );
            node.effects = EffectRack::prepare(std::slice::from_ref(&effect), 48_000);
            builder
                .add_node(node)
                .add_node(NodeSpec::master(9))
                .route(1, 9, 1.0);
            let curves = if lane {
                vec![AutomationCurve {
                    segments: vec![daw_core::AutomationSegment::Curve {
                        bend: 0.5.try_into().unwrap(),
                    }],
                    node: 1,
                    param: AutomationParam::NativeEffect {
                        device: effect.uid,
                        param: param as u16,
                    },
                    points: vec![(0, 0.2), (4096, 0.9)],
                }]
            } else {
                Vec::new()
            };
            let mut graph = builder.build().unwrap();
            graph.set_sequencer(
                ArrangementSequencer::new(&ArrangementSchedule::new(vec![], curves))
                    .with_revision(revision),
            );
            graph
        };
        let (mut control, mut engine) = create_engine(graph(true, 0));
        let (mut reference_control, mut reference) = create_engine(graph(false, 0));
        control.immediate(EngineCommand::Play).unwrap();
        reference_control.immediate(EngineCommand::Play).unwrap();
        let mut actual = [0.0; 256];
        let mut expected = [0.0; 256];
        let mut heard_lane = false;
        for block in 0..64 {
            if block == 8 {
                // A recompile that drops the lane arrives as one live swap:
                // the new schedule has no curve for this parameter.
                assert!(control.replace_graph_live(graph(false, 1), 1).is_ok());
            }
            engine.process_interleaved(&mut actual, 2);
            reference.process_interleaved(&mut expected, 2);
            if block < 8 {
                heard_lane |= actual
                    .iter()
                    .zip(expected)
                    .any(|(a, b)| (a - b).abs() > 0.01);
            }
            if block >= 40 {
                // The copied filter state and 5 ms cutoff glide settle long
                // before this: with the lane gone the node runs at its
                // manual values, matching the never-automated reference.
                let error = actual
                    .iter()
                    .zip(expected)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0_f32, f32::max);
                assert!(error < 0.0001, "{kind:?} {param:?} block {block}: {error}");
            }
        }
        assert!(
            heard_lane,
            "{kind:?} {param:?}: the lane never changed the sound"
        );
    }
}

#[test]
fn native_automation_survives_live_graph_handover() {
    use daw_core::{BuiltinEffect, BuiltinEffectKind, EffectParam};
    use daw_engine::{
        ArrangementSchedule, ArrangementSequencer, AutomationCurve, AutomationParam,
        effects::EffectRack,
    };

    for (kind, param) in [
        (BuiltinEffectKind::Filter, EffectParam::Cutoff),
        (BuiltinEffectKind::Filter, EffectParam::Resonance),
        (BuiltinEffectKind::Bitcrusher, EffectParam::Wet),
    ] {
        let effect = BuiltinEffect::new(kind);
        let graph = || {
            let mut builder = GraphBuilder::new(48_000);
            let mut node = NodeSpec::audio(
                1,
                Source::Tone {
                    frequency_hz: 220.0,
                    phase: 0.0,
                },
            );
            node.effects = EffectRack::prepare(std::slice::from_ref(&effect), 48_000);
            builder
                .add_node(node)
                .add_node(NodeSpec::master(9))
                .route(1, 9, 1.0);
            let mut graph = builder.build().unwrap();
            graph.set_sequencer(ArrangementSequencer::new(&ArrangementSchedule::new(
                vec![],
                vec![AutomationCurve {
                    segments: vec![daw_core::AutomationSegment::Curve {
                        bend: 0.5.try_into().unwrap(),
                    }],
                    node: 1,
                    param: AutomationParam::NativeEffect {
                        device: effect.uid,
                        param: param as u16,
                    },
                    points: vec![(0, 0.2), (4096, 0.9)],
                }],
            )));
            graph
        };
        let (mut control, mut engine) = create_engine(graph());
        let (mut reference_control, mut reference) = create_engine(graph());
        control.immediate(EngineCommand::Play).unwrap();
        reference_control.immediate(EngineCommand::Play).unwrap();
        let mut actual = [0.0; 256];
        let mut expected = [0.0; 256];
        for block in 0..32 {
            if block == 8 {
                assert!(control.replace_graph_live(graph(), 1).is_ok());
            }
            engine.process_interleaved(&mut actual, 2);
            reference.process_interleaved(&mut expected, 2);
            if block >= 11 {
                let error = actual
                    .iter()
                    .zip(expected)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0_f32, f32::max);
                assert!(error < 0.0001, "{kind:?} {param:?} block {block}: {error}");
            }
        }
    }
}
