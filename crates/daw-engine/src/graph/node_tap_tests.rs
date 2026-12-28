// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{GraphBuilder, NodeSpec, Source, StereoFrame};
use assert_no_alloc::assert_no_alloc;

#[test]
fn mix_mf02_node_tap_renders_without_allocating() {
    const FRAMES: usize = 128;
    let mut builder = GraphBuilder::new(48_000);
    builder.add_node(NodeSpec::audio(
        1,
        Source::Tone {
            frequency_hz: 440.0,
            phase: 0.0,
        },
    ));
    builder.add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let mut graph = builder.build().expect("graph");
    assert!(!graph.install_offline_node_tap(99, FRAMES));
    assert!(graph.offline_node_tap(FRAMES).is_none());
    assert!(graph.install_offline_node_tap(0, FRAMES));
    let silent = StereoFrame::ZERO;
    let mut out = vec![silent; FRAMES];
    assert_no_alloc(|| {
        for call in 0..2 {
            graph.render_block(call * FRAMES as u64, &mut out);
            let (pre, post) = graph.offline_node_tap(FRAMES).expect("whole tap");
            assert_eq!((pre.len(), post.len()), (FRAMES, FRAMES));
            assert!(pre.iter().any(|frame| *frame != silent));
            assert!(post.iter().any(|frame| *frame != silent));
        }
    });
}
