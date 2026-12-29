// SPDX-License-Identifier: GPL-3.0-or-later
//! A graph and what is sent right after it arrive in different queues. The
//! callback can look for a graph just before both come.

use super::*;
use crate::graph::{GraphBuilder, NodeSpec, Source};
use crate::session::SessionLaunch;

thread_local! {
    static AFTER_PEEK: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

pub(super) fn after_peek() {
    if let Some(send) = AFTER_PEEK.take() {
        send();
    }
}

#[test]
fn an_empty_session_queue_does_not_consume_a_late_publication() {
    for mixer in [true, false] {
        let (mut controller, mut engine) = create_engine(tone_graph());
        controller.immediate(EngineCommand::Play).unwrap();
        let publish = Box::new(move || {
            assert!(controller.replace_graph(tone_graph()).is_ok());
            controller.immediate(EngineCommand::Play).unwrap();
            if mixer {
                let silence = EngineCommand::SetGain { node: 1, gain: 0.0 };
                controller.update_session_mixer(vec![silence]).unwrap();
            } else {
                controller.launch_session(SessionLaunch::new(0)).unwrap();
            }
        });
        if mixer {
            AFTER_PEEK.set(Some(publish));
        } else {
            // The callback looks at mixer changes before it looks at launches.
            AFTER_PEEK.set(Some(Box::new(move || AFTER_PEEK.set(Some(publish)))));
        }
        let mut block = [0.0_f32; 256];
        engine.process_interleaved(&mut block, 2);
        assert!(block.iter().any(|sample| sample.abs() > 0.01));
        if mixer {
            assert_eq!(engine.session_mix.slots(), 1, "the old graph took the mute");
            assert_eq!(loudest(&mut engine), 0.0, "the new graph lost its mute");
            assert!(engine.playing(), "a stopped graph proves nothing");
        } else {
            assert_eq!(engine.sessions.slots(), 1, "the old graph took the launch");
            engine.process_interleaved(&mut block, 2);
            assert_eq!(engine.sessions.slots(), 0);
        }
    }
}

fn tone_graph() -> AudioGraph {
    graph_with(440.0)
}

fn graph_with(frequency_hz: f32) -> AudioGraph {
    let mut builder = GraphBuilder::new(48_000);
    let source = Source::Tone {
        frequency_hz,
        phase: 0.0,
    };
    builder.add_node(NodeSpec::audio(1, source));
    builder.add_node(NodeSpec::master(99));
    builder.route(1, 99, 1.0);
    builder.build().unwrap()
}

/// One callback finds what `send` sends for a new graph, but not yet the graph.
/// The next one finds that too.
fn callback_between(
    controller: &mut Controller,
    engine: &mut RenderEngine,
    send: impl FnOnce(&mut Controller),
) {
    let mut block = [0.0_f32; 256];
    controller.epoch += 1;
    send(controller);
    controller.epoch -= 1;
    engine.process_interleaved(&mut block, 2);
    assert!(controller.replace_graph(tone_graph()).is_ok());
    engine.process_interleaved(&mut block, 2);
}

fn loudest(engine: &mut RenderEngine) -> f32 {
    let mut block = [0.0_f32; 4096];
    engine.process_interleaved(&mut block, 2);
    engine.process_interleaved(&mut block, 2);
    block
        .iter()
        .fold(0.0, |peak, sample| peak.max(sample.abs()))
}

#[test]
fn play_waits_for_the_graph_it_was_sent_after() {
    let (mut controller, mut engine) = create_engine(tone_graph());
    callback_between(&mut controller, &mut engine, |controller| {
        controller.seek_arrangement(4_800, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
    });
    assert!(engine.playing(), "the app shows a playing song");
    assert_eq!(engine.project_frame(), 4_928);
}

#[test]
fn a_mixer_change_waits_for_the_graph_it_was_sent_after() {
    let (mut controller, mut engine) = create_engine(tone_graph());
    callback_between(&mut controller, &mut engine, |controller| {
        let silence = EngineCommand::SetGain { node: 1, gain: 0.0 };
        controller.update_session_mixer(vec![silence]).unwrap();
    });
    controller.immediate(EngineCommand::Play).unwrap();
    assert_eq!(loudest(&mut engine), 0.0);
}

#[test]
fn a_session_launch_waits_for_the_graph_it_was_sent_after() {
    let (mut controller, mut engine) = create_engine(tone_graph());
    controller.epoch += 1;
    controller.launch_session(SessionLaunch::new(0)).unwrap();
    controller.epoch -= 1;
    let mut block = [0.0_f32; 256];
    engine.process_interleaved(&mut block, 2);
    assert_eq!(engine.sessions.slots(), 1, "the old graph took it");
    assert!(controller.replace_graph(tone_graph()).is_ok());
    engine.process_interleaved(&mut block, 2);
    assert_eq!(engine.sessions.slots(), 0);
}

#[test]
fn a_replaced_graph_cannot_record_into_an_older_take() {
    for session in [false, true] {
        let (mut controller, mut engine) = create_engine(graph_with(0.0));
        let (capture, mut recorded, status) = TrackCapture::new(1, false, 4096);
        if session {
            controller
                .begin_track_capture(capture, 37, 0, None)
                .unwrap();
        } else {
            controller.start_track_capture(capture).unwrap();
        }
        // Same node number, different audio. The old command must not attach.
        assert!(controller.replace_graph(tone_graph()).is_ok());
        controller.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut [0.0; 256], 2);
        assert!(status.producer_stopped());
        assert!(recorded.pop().is_err());
        if session {
            assert_eq!(
                controller
                    .telemetry()
                    .session_recording_rejected
                    .load(Ordering::Acquire),
                37
            );
        }
        let (next, _frames, next_status) = TrackCapture::new(1, false, 4096);
        controller.start_track_capture(next).unwrap();
        engine.process_interleaved(&mut [0.0; 256], 2);
        assert_eq!(next_status.frames(), 128);
    }
}

#[test]
fn a_hard_replacement_preserves_only_the_attached_takes_original_frames() {
    for session in [false, true] {
        let (mut controller, mut engine) = create_engine(graph_with(0.0));
        // A Session take is admitted only during running playback.
        controller.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut [0.0; 256], 2);
        let (capture, mut recorded, status) = TrackCapture::new(1, false, 4096);
        if session {
            controller
                .begin_track_capture(capture, 37, 128, None)
                .unwrap();
        } else {
            controller.start_track_capture(capture).unwrap();
        }
        engine.process_interleaved(&mut [0.0; 256], 2);
        assert_eq!(status.frames(), 128);
        assert!(!status.producer_stopped());
        // Same node, latency and project position: continuity alone would
        // accept a block of the replacement tone into the silent take.
        assert!(controller.replace_graph(tone_graph()).is_ok());
        controller.immediate(EngineCommand::Play).unwrap();
        let mut output = [0.0; 256];
        engine.process_interleaved(&mut output, 2);
        assert!(output.iter().any(|sample| sample.abs() > 0.01));
        assert!(status.producer_stopped() && status.interrupted());
        assert_eq!((status.first_frame(), status.frames()), (Some(128), 128));
        for _ in 0..128 {
            assert_eq!(recorded.pop().unwrap(), StereoFrame::ZERO);
        }
        assert!(recorded.pop().is_err());
        let (next, _frames, next_status) = TrackCapture::new(1, false, 4096);
        controller.start_track_capture(next).unwrap();
        engine.process_interleaved(&mut output, 2);
        assert_eq!(next_status.frames(), 128);
    }
}

#[test]
fn a_recording_waits_for_the_graph_it_was_sent_after() {
    let silent = graph_with(0.0);
    let (mut controller, mut engine) = create_engine(silent);
    let (capture, mut recorded, status) = TrackCapture::new(1, false, 4_096);
    callback_between(&mut controller, &mut engine, |controller| {
        controller.start_track_capture(capture).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
    });
    assert_eq!((status.first_frame(), status.frames()), (Some(0), 128));
    let heard = std::iter::from_fn(|| recorded.pop().ok()).any(|frame| frame.left.abs() > 0.01);
    assert!(heard, "the old graph was recorded");
}
