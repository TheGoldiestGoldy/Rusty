// SPDX-License-Identifier: GPL-3.0-or-later
//! The input monitor sizes its cushion from the block the output device
//! really uses, which can differ from the requested buffer setting.
use daw_engine::{
    engine::{EngineCommand, create_engine},
    graph::{GraphBuilder, NodeSpec, Source, StereoFrame},
    monitor::RecordingMonitor,
};
use std::sync::Arc;

/// Returns, for each output callback, the left channel and the number of
/// frames captured by then. Each captured sample carries its capture time.
fn monitor(requested: u32, input: usize, output: usize) -> Vec<(Vec<f32>, usize)> {
    let ring = Arc::new(RecordingMonitor::new());
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::LiveInput {
                cursor: ring.clocked_cursor(requested),
                monitor: Arc::clone(&ring),
            },
        ))
        .add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller
        .immediate(EngineCommand::SetMonitoring(true))
        .unwrap();

    let mut data = vec![0.0_f32; output * 2];
    let mut captured = 0;
    (1..=200)
        .map(|callback| {
            while captured < callback * output {
                ring.note_input_buffer(input);
                for _ in 0..input {
                    captured += 1;
                    let value = captured as f32 * 1.0e-6;
                    ring.write(StereoFrame {
                        left: value,
                        right: value,
                    });
                }
            }
            engine.note_device_callback(output);
            engine.process_interleaved(&mut data, 2);
            let left = data.chunks_exact(2).map(|frame| frame[0]).collect();
            (left, captured)
        })
        .collect()
}

#[test]
fn a_larger_device_block_than_requested_does_not_drop_out() {
    for (callback, (heard, _)) in monitor(128, 128, 1024).iter().enumerate().skip(20) {
        let silent = heard.iter().filter(|sample| **sample == 0.0).count();
        assert_eq!(silent, 0, "{silent} silent frames in callback {callback}");
    }
}

#[test]
fn a_smaller_device_block_than_requested_does_not_add_latency() {
    let blocks = monitor(2048, 128, 128);
    let (heard, captured) = blocks.last().unwrap();
    let latency = *captured as f32 - heard.last().unwrap() * 1.0e6;
    assert!(latency < 512.0, "{latency} frames behind the input");
}
