// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use daw_engine::{GraphBuilder, NodeSpec, Source, StereoFrame, create_engine};

#[test]
fn an_unread_first_signal_cannot_reappear_on_a_late_silent_block() {
    check_trace(true);
}

#[test]
fn stale_trace_expires_and_reopen_or_replacement_needs_new_audio() {
    check_trace(false);
}

fn check_trace(delayed_first_read: bool) {
    let store = NativeParamStore::new(&[]);
    let other = NativeParamStore::new(&[]);
    let mut node = NodeSpec::audio(
        1,
        Source::Samples {
            frames: {
                let mut frames = vec![
                    StereoFrame {
                        left: 0.5,
                        right: 0.25
                    };
                    1024
                ];
                frames[8..16].fill(StereoFrame::ZERO);
                frames.into()
            },
            start_frame: 0,
        },
    );
    node.set_native_scope(&store);
    let mut builder = GraphBuilder::new(48000);
    builder
        .add_node(node)
        .add_node(NodeSpec::master(2))
        .route(1, 2, 1.0);
    let (mut control, mut engine) = create_engine(builder.build().unwrap());
    control.immediate(daw_engine::EngineCommand::Play).unwrap();
    let t = control.telemetry();
    let mut state = NativeScopeState::default();
    state.update(0., t, &store);
    engine.process_interleaved(&mut [0.; 16], 2);
    if delayed_first_read {
        engine.process_interleaved(&mut [0.; 16], 2);
        state.update(0.20, t, &store);
        assert!(state.samples.is_empty());
        engine.process_interleaved(&mut [0.; 16], 2);
        state.update(0.24, t, &store);
        assert_eq!(state.samples, [0.375; 8]);
        return;
    }
    state.update(0.04, t, &store);
    assert_eq!(state.samples, [0.375; 8]);
    state.update(0.14, t, &store);
    assert_eq!(state.samples, [0.375; 8]);
    state.update(0.20, t, &store);
    assert!(state.samples.is_empty());
    engine.process_interleaved(&mut [0.; 16], 2);
    state.update(0.24, t, &store);
    assert!(
        state.samples.is_empty(),
        "silent frames revived expired history"
    );
    state.update(0.25, t, &other);
    assert!(state.samples.is_empty());
    state.update(0.26, t, &store);
    assert!(state.samples.is_empty());
    engine.process_interleaved(&mut [0.; 16], 2);
    state.update(0.31, t, &store);
    assert_eq!(state.samples, [0.375; 8]);
    let previous = state.request.unwrap();
    state.finish_frame();
    state.finish_frame();
    assert!(t.read_native_scope(previous, &mut [0.; 8]).is_none());
    state.update(0.32, t, &store);
    assert!(state.samples.is_empty());
    engine.process_interleaved(&mut [0.; 16], 2);
    state.update(0.37, t, &store);
    assert_eq!(state.samples, [0.375; 8]);
    t.graph_swaps.fetch_add(1, Ordering::Release);
    state.update(0.38, t, &store);
    assert!(state.samples.is_empty());
}
