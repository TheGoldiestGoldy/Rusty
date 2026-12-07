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
                node: 3,
                param: AutomationParam::Gain,
                points: (0..40)
                    .map(|i| (i * 97, if i % 2 == 0 { 0.1 } else { 1.4 }))
                    .collect(),
            },
            AutomationCurve {
                node: 4,
                param: AutomationParam::Pan,
                points: (0..30)
                    .map(|i| (50 + i * 151, if i % 2 == 0 { -0.9 } else { 0.7 }))
                    .collect(),
            },
            AutomationCurve {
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
