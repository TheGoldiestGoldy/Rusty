// SPDX-License-Identifier: GPL-3.0-or-later
//! Gain and pan ramps render inside blocks (and on render workers) with
//! output bit-identical to the per-frame path. The reference renders in
//! one-frame callbacks, which always takes the per-frame path.

use daw_engine::{
    ArrangementSchedule, ArrangementSequencer, AutomationCurve, AutomationParam, EngineCommand,
    GraphBuilder, NodeSpec, ScheduledCommand, Source, create_engine, parallel::RenderPool,
};

const NODES: u32 = 8;
const GROUP: u32 = 50;
const MASTER: u32 = 99;

fn graph(automation: bool) -> daw_engine::AudioGraph {
    let mut builder = GraphBuilder::new(48_000);
    for id in 1..=NODES {
        let mut node = NodeSpec::audio(
            id,
            Source::Tone {
                frequency_hz: 90.0 * id as f32,
                phase: 0.0,
            },
        );
        node.gain = 0.3;
        builder.add_node(node);
        builder.route(id, if id % 2 == 0 { GROUP } else { MASTER }, 0.5);
    }
    builder
        .add_node(NodeSpec::returns(GROUP))
        .add_node(NodeSpec::master(MASTER))
        .route(GROUP, MASTER, 0.8);
    let mut graph = builder.build().unwrap();
    if automation {
        // Many short segments on gain and pan, crossing block boundaries.
        let curves = vec![
            AutomationCurve {
                segments: Vec::new(),
                node: 3,
                param: AutomationParam::Gain,
                points: (0..40)
                    .map(|i| (i * 97, if i % 2 == 0 { 0.1 } else { 1.4 }))
                    .collect(),
            },
            AutomationCurve {
                segments: Vec::new(),
                node: 4,
                param: AutomationParam::Pan,
                points: (0..30)
                    .map(|i| (50 + i * 151, if i % 2 == 0 { -0.9 } else { 0.7 }))
                    .collect(),
            },
            AutomationCurve {
                segments: Vec::new(),
                node: GROUP,
                param: AutomationParam::Gain,
                points: vec![(0, 1.0), (2_000, 0.0), (2_001, 3.9), (3_500, 0.5)],
            },
        ];
        let schedule = ArrangementSchedule::new(Vec::new(), curves);
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
    }
    graph
}

/// Fader, pan and launch-style ramps, some ending mid-block, one
/// retargeting a running ramp, one aimed past the clamp.
fn commands() -> Vec<ScheduledCommand> {
    let at = |frame, command| ScheduledCommand {
        at_engine_frame: frame,
        command,
    };
    vec![
        at(
            0,
            EngineCommand::RampGain {
                node: 1,
                target_gain: 1.2,
                duration_frames: 1_000,
            },
        ),
        at(
            10,
            EngineCommand::RampPan {
                node: 2,
                target_pan: -1.0,
                duration_frames: 200,
            },
        ),
        // Session launch ramp: 128 frames, starting off the block grid.
        at(
            300,
            EngineCommand::RampGain {
                node: 5,
                target_gain: 0.0,
                duration_frames: 128,
            },
        ),
        at(
            333,
            EngineCommand::RampGain {
                node: 1,
                target_gain: 0.05,
                duration_frames: 77,
            },
        ),
        at(
            700,
            EngineCommand::RampGain {
                node: 6,
                target_gain: 9.0,
                duration_frames: 1,
            },
        ),
        at(900, EngineCommand::SetPan { node: 2, pan: 0.3 }),
        at(
            1_234,
            EngineCommand::RampPan {
                node: 7,
                target_pan: 1.0,
                duration_frames: 3_000,
            },
        ),
        at(2_100, EngineCommand::Stop),
        at(
            2_150,
            EngineCommand::RampGain {
                node: 8,
                target_gain: 2.0,
                duration_frames: 400,
            },
        ),
        at(2_700, EngineCommand::Play),
    ]
}

fn render(automation: bool, callback_frames: usize, workers: usize) -> Vec<f32> {
    let (mut controller, mut engine) = create_engine(graph(automation));
    engine.set_render_pool(RenderPool::start(workers, false));
    controller.immediate(EngineCommand::Play).unwrap();
    for command in commands() {
        controller.schedule(command).unwrap();
    }
    let total = 6_000;
    let mut out = Vec::with_capacity(total * 2);
    let mut block = vec![0.0_f32; callback_frames * 2];
    while out.len() < total * 2 {
        engine.process_interleaved(&mut block, 2);
        out.extend_from_slice(&block);
    }
    out.truncate(total * 2);
    out
}

fn assert_identical(a: &[f32], b: &[f32], what: &str) {
    assert!(a.iter().any(|s| *s != 0.0), "{what}: silent");
    for (frame, (x, y)) in a.iter().zip(b).enumerate() {
        assert_eq!(
            x.to_bits(),
            y.to_bits(),
            "{what}: sample {frame}: {x} vs {y}"
        );
    }
}

#[test]
fn ramps_inside_blocks_are_bit_identical_to_the_per_frame_path() {
    let reference = render(false, 1, 0);
    assert_identical(&render(false, 128, 0), &reference, "128-frame blocks");
    assert_identical(&render(false, 100, 0), &reference, "100-frame callbacks");
}

#[test]
fn automation_curves_inside_blocks_are_bit_identical_to_the_per_frame_path() {
    let reference = render(true, 1, 0);
    assert_identical(
        &render(true, 128, 0),
        &reference,
        "automation, 128-frame blocks",
    );
}

#[test]
fn ramps_on_render_workers_are_bit_identical_to_the_per_frame_path() {
    let reference = render(true, 1, 0);
    assert_identical(&render(true, 128, 3), &reference, "automation, 3 workers");
}

/// An armed input is heard while stopped in the block path too, not only
/// while its arm ramp forces the per-frame path.
#[test]
fn armed_input_is_heard_while_stopped_after_its_arm_ramp_ends() {
    use daw_engine::{StereoFrame, monitor::RecordingMonitor};
    use std::sync::Arc;
    let monitor = Arc::new(RecordingMonitor::new());
    let mut builder = GraphBuilder::new(48_000);
    let mut node = NodeSpec::audio(
        1,
        Source::LiveInput {
            monitor: Arc::clone(&monitor),
            cursor: Default::default(),
        },
    );
    node.gain = 0.0;
    builder
        .add_node(node)
        .add_node(NodeSpec::master(2))
        .route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller
        .immediate(EngineCommand::SetMonitoring(true))
        .unwrap();
    controller
        .immediate(EngineCommand::RampGain {
            node: 1,
            target_gain: 1.0,
            duration_frames: 128,
        })
        .unwrap();
    let mut out = [0.0_f32; 256];
    for callback in 0..8 {
        for _ in 0..128 {
            monitor.write(StereoFrame {
                left: 0.25,
                right: 0.25,
            });
        }
        engine.process_interleaved(&mut out, 2);
        if callback >= 2 {
            assert!(
                out.iter().all(|s| (*s - 0.25).abs() < 1e-6),
                "callback {callback}: input lost after the ramp"
            );
        }
    }
}

#[test]
fn curved_gain_and_hold_match_exact_frames_in_live_and_offline_render() {
    use daw_core::AutomationSegment;
    use daw_engine::StereoFrame;
    use std::sync::Arc;

    let shape = AutomationSegment::Curve {
        bend: 1.0.try_into().unwrap(),
    };
    let curve = AutomationCurve {
        node: 1,
        param: AutomationParam::Gain,
        points: vec![(3, 0.0), (19, 1.0), (27, 0.25), (49, 0.5)],
        segments: vec![shape, AutomationSegment::Hold, AutomationSegment::Linear],
    };
    let schedule = ArrangementSchedule::new(Vec::new(), vec![curve.clone()]);
    let graph = || {
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::master(2));
        builder
            .add_node(NodeSpec::audio(
                1,
                Source::Samples {
                    frames: Arc::from(vec![
                        StereoFrame {
                            left: 0.25,
                            right: 0.25
                        };
                        96
                    ]),
                    start_frame: 0,
                },
            ))
            .route(1, 2, 1.0);
        let mut graph = builder.build().unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        graph
    };
    let expected = |frame| curve.value_at(frame).unwrap() * 0.25;
    let mut exported = Vec::new();
    daw_engine::offline::render_offline(graph(), 80, &[], |chunk| {
        exported.extend_from_slice(chunk);
        Ok::<(), ()>(())
    })
    .unwrap();
    for (frame, sample) in exported.chunks_exact(2).enumerate() {
        assert_eq!(sample, [expected(frame as u64); 2], "export frame {frame}");
    }
    assert_eq!(
        expected(11),
        0.1875,
        "the bend is audibly different at the midpoint"
    );
    assert_eq!(expected(26), 0.25);
    assert_eq!(expected(27), 0.0625);
    for callback in [1, 7, 64] {
        let (mut controller, mut engine) = create_engine(graph());
        controller
            .immediate(EngineCommand::SetArrangementLoop {
                start: 11,
                end: 42,
                enabled: true,
            })
            .unwrap();
        controller.seek_arrangement(28, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut frame = 28;
        let mut samples = vec![0.0; callback * 2];
        for _ in 0..96_usize.div_ceil(callback) {
            engine.process_interleaved(&mut samples, 2);
            for sample in samples.chunks_exact(2) {
                assert_eq!(
                    sample,
                    [expected(frame); 2],
                    "live frame {frame}, callback {callback}"
                );
                frame = if frame + 1 == 42 { 11 } else { frame + 1 };
            }
        }
    }
}

#[test]
fn curved_native_effect_families_match_live_and_export_pcm() {
    use daw_core::{
        AutomationSegment, BuiltinEffect, BuiltinEffectKind as Kind, EffectParam as Param,
    };
    use daw_engine::{StereoFrame, effects::EffectRack};
    use std::sync::Arc;

    const FRAMES: usize = 6_000;
    let input: Arc<[StereoFrame]> = (0..FRAMES + 1024)
        .map(|frame| {
            let t = frame as f32 * std::f32::consts::TAU / 48_000.0;
            let value = 0.33 * (t * 70.0).sin() + 0.27 * (t * 2700.0).sin();
            StereoFrame {
                left: value,
                right: value,
            }
        })
        .collect::<Vec<_>>()
        .into();
    let shape = AutomationSegment::Curve {
        bend: (-0.75).try_into().unwrap(),
    };
    for (kind, param) in [
        (Kind::Eq3, 0),
        (Kind::Eq8, 0),
        (Kind::VocalReverb, Param::Wet as u16),
        (Kind::GuitarReverb, Param::Wet as u16),
        (Kind::Compressor, Param::Threshold as u16),
        (Kind::Delay, Param::Wet as u16),
        (Kind::Filter, Param::Cutoff as u16),
        (Kind::Saturator, Param::SatDrive as u16),
        (Kind::Limiter, Param::Ceiling as u16),
        (Kind::Bitcrusher, Param::Downsample as u16),
    ] {
        let effect = BuiltinEffect::new(kind);
        let schedule = ArrangementSchedule::new(
            Vec::new(),
            vec![AutomationCurve {
                node: 1,
                param: AutomationParam::NativeEffect {
                    device: effect.uid,
                    param,
                },
                points: vec![(0, 0.0), (700, 0.9), (2001, 0.15), (4404, 0.75)],
                segments: vec![shape, AutomationSegment::Hold, shape],
            }],
        );
        let graph = |automation| {
            let mut source = NodeSpec::audio(
                1,
                Source::Samples {
                    frames: input.clone(),
                    start_frame: 0,
                },
            );
            source.effects = EffectRack::prepare(std::slice::from_ref(&effect), 48_000);
            let mut builder = GraphBuilder::new(48_000);
            builder
                .add_node(source)
                .add_node(NodeSpec::master(2))
                .route(1, 2, 1.0);
            let mut graph = builder.build().unwrap();
            if let Some(automation) = automation {
                graph.set_sequencer(automation);
            }
            graph
        };
        let export = |graph| {
            let mut exported = Vec::new();
            daw_engine::offline::render_offline(graph, FRAMES as u64, &[], |chunk| {
                exported.extend_from_slice(chunk);
                Ok::<(), ()>(())
            })
            .unwrap();
            exported
        };
        let exported = export(graph(Some(ArrangementSequencer::new(&schedule))));
        assert_ne!(
            exported,
            export(graph(None)),
            "{kind:?} must change the PCM"
        );
        let (mut controller, mut engine) =
            create_engine(graph(Some(ArrangementSequencer::new(&schedule))));
        controller.immediate(EngineCommand::Play).unwrap();
        let mut block = [0.0; 257 * 2];
        for (index, expected) in exported.chunks(block.len()).enumerate() {
            engine.process_interleaved(&mut block[..expected.len()], 2);
            assert_eq!(expected, &block[..expected.len()], "{kind:?} block {index}");
        }
    }
}
