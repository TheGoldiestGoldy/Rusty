// SPDX-License-Identifier: GPL-3.0-or-later
//! The audio-side arrangement sequencer: events land on their exact frame,
//! seeks, loop wraps and graph swaps chase, and nothing depends on the UI
//! thread running.
use daw_engine::{
    ArrangementSchedule, ArrangementSequencer, AudioGraph, EngineCommand, GraphBuilder, NodeSpec,
    Source, StereoFrame, create_engine,
};

/// Node 1 plays `frames` (left channel) into the master.
fn graph_with(frames: Vec<StereoFrame>, midi: bool) -> AudioGraph {
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::Samples {
                frames: frames.into(),
                start_frame: 0,
            },
        ))
        .add_node(NodeSpec::master(10))
        .route(1, 10, 1.0);
    if midi {
        builder.add_node(NodeSpec::midi(2)).route(2, 10, 1.0);
    }
    builder.build().unwrap()
}

fn constant(len: usize) -> Vec<StereoFrame> {
    vec![
        StereoFrame {
            left: 1.0,
            right: 0.0,
        };
        len
    ]
}

/// Each frame carries its own index, so the output shows the project frame.
fn indexed(len: usize) -> Vec<StereoFrame> {
    (0..len)
        .map(|i| StereoFrame {
            left: i as f32 / 64.0,
            right: 0.0,
        })
        .collect()
}

fn gain(frame: u64, gain: f32) -> (u64, EngineCommand) {
    (frame, EngineCommand::SetGain { node: 1, gain })
}

fn sequencer(events: Vec<(u64, EngineCommand)>, revision: u64) -> ArrangementSequencer {
    ArrangementSequencer::new(&ArrangementSchedule::new(events, Vec::new())).with_revision(revision)
}

/// Render `frames` frames in callbacks of `buffer` frames; left channel.
fn render(engine: &mut daw_engine::RenderEngine, frames: usize, buffer: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames);
    let mut block = vec![0.0_f32; buffer * 2];
    while out.len() < frames {
        engine.process_interleaved(&mut block, 2);
        out.extend(block.chunks(2).map(|frame| frame[0]));
    }
    out.truncate(frames);
    out
}

#[test]
fn events_land_on_their_exact_frame_in_every_buffer_size() {
    for buffer in [1, 17, 64, 128, 333, 1024] {
        let mut graph = graph_with(constant(4096), false);
        graph.set_sequencer(sequencer(
            vec![
                gain(77, 0.0),
                gain(200, 1.0),
                gain(1025, 0.5),
                gain(3000, 0.0),
            ],
            1,
        ));
        let (mut ui, mut engine) = create_engine(graph);
        ui.seek_arrangement(0, 1).unwrap();
        ui.immediate(EngineCommand::Play).unwrap();
        let out = render(&mut engine, 4000, buffer);
        for (frame, sample) in out.iter().enumerate() {
            let expected = match frame {
                0..77 => 1.0,
                77..200 => 0.0,
                200..1025 => 1.0,
                1025..3000 => 0.5,
                _ => 0.0,
            };
            assert_eq!(*sample, expected, "buffer {buffer}, frame {frame}");
        }
    }
}

#[test]
fn events_far_ahead_play_without_the_ui_thread() {
    // Ten seconds of events and nobody touches the controller after Play:
    // there is no lookahead window for a stalled UI to run dry.
    let seconds = 10;
    let events: Vec<_> = (0..seconds * 4)
        .map(|i| gain(i * 12_000 + 6_000, if i % 2 == 0 { 0.0 } else { 1.0 }))
        .collect();
    let mut graph = graph_with(constant(48_000 * seconds as usize), false);
    graph.set_sequencer(sequencer(events, 1));
    let (mut ui, mut engine) = create_engine(graph);
    ui.immediate(EngineCommand::Play).unwrap();
    let out = render(&mut engine, 48_000 * seconds as usize, 512);
    let changes = out.windows(2).filter(|pair| pair[0] != pair[1]).count();
    assert_eq!(changes, seconds as usize * 4);
    assert_eq!(out[6_000 - 1], 1.0);
    assert_eq!(out[6_000], 0.0);
    assert_eq!(out[48_000 * 9 + 42_000], 1.0);
}

#[test]
fn loop_laps_repeat_events_at_the_loop_start_and_inside_it() {
    let mut graph = graph_with(indexed(32), false);
    graph.set_sequencer(sequencer(vec![gain(4, 1.0), gain(6, 0.0)], 1));
    let (mut ui, mut engine) = create_engine(graph);
    ui.immediate(EngineCommand::SetArrangementLoop {
        start: 4,
        end: 8,
        enabled: true,
    })
    .unwrap();
    ui.seek_arrangement(0, 1).unwrap();
    ui.immediate(EngineCommand::Play).unwrap();
    let out = render(&mut engine, 20, 3);
    let played: Vec<u32> = out.iter().map(|v| (v * 64.0).round() as u32).collect();
    assert_eq!(
        played,
        [0, 1, 2, 3, 4, 5, 0, 0, 4, 5, 0, 0, 4, 5, 0, 0, 4, 5, 0, 0]
    );
}

#[test]
fn a_seek_chases_notes_held_across_the_new_position() {
    let note = 64;
    let mut graph = graph_with(Vec::new(), true);
    graph.set_sequencer(sequencer(
        vec![
            (
                0,
                EngineCommand::NoteOn {
                    node: 2,
                    note,
                    velocity: 110,
                },
            ),
            (96_000, EngineCommand::NoteOff { node: 2, note }),
        ],
        1,
    ));
    let (mut ui, mut engine) = create_engine(graph);
    ui.seek_arrangement(48_000, 1).unwrap();
    ui.immediate(EngineCommand::Play).unwrap();
    let out = render(&mut engine, 2_048, 256);
    assert!(
        out[..256].iter().any(|s| s.abs() > 0.01),
        "the held note sounds right after the seek"
    );
    // Past the note's end: nothing to chase, silence.
    ui.seek_arrangement(100_000, 2).unwrap();
    let _ = render(&mut engine, 256, 256);
    let out = render(&mut engine, 48_000, 256);
    assert!(out[24_000..].iter().all(|s| s.abs() < 1e-5));
}

#[test]
fn a_loop_wrap_releases_notes_crossing_the_end_and_strikes_them_again() {
    // A note from 0 to 20 000 inside a loop 0..10 000: at each wrap it is
    // released (no stuck voice) and struck again by the chase at 0.
    let note = 60;
    let mut graph = graph_with(Vec::new(), true);
    graph.set_sequencer(sequencer(
        vec![
            (
                0,
                EngineCommand::NoteOn {
                    node: 2,
                    note,
                    velocity: 100,
                },
            ),
            (20_000, EngineCommand::NoteOff { node: 2, note }),
        ],
        1,
    ));
    let (mut ui, mut engine) = create_engine(graph);
    ui.immediate(EngineCommand::SetArrangementLoop {
        start: 0,
        end: 10_000,
        enabled: true,
    })
    .unwrap();
    ui.seek_arrangement(0, 1).unwrap();
    ui.immediate(EngineCommand::Play).unwrap();
    let out = render(&mut engine, 40_000, 128);
    for lap in 0..4 {
        let start = lap * 10_000;
        assert!(
            out[start + 1_000..start + 9_000]
                .iter()
                .any(|s| s.abs() > 0.01),
            "lap {lap} sounds"
        );
    }
    // Stop the loop and play past the note's end: the voice ends.
    ui.immediate(EngineCommand::SetArrangementLoop {
        start: 0,
        end: 0,
        enabled: false,
    })
    .unwrap();
    let out = render(&mut engine, 96_000, 128);
    assert!(
        out[90_000..].iter().all(|s| s.abs() < 1e-5),
        "no stuck note"
    );
}

#[test]
fn a_replacement_sequencer_takes_over_at_the_current_frame() {
    let mut graph = graph_with(constant(4096), false);
    graph.set_sequencer(sequencer(vec![gain(1000, 0.0)], 1));
    let (mut ui, mut engine) = create_engine(graph);
    ui.immediate(EngineCommand::Play).unwrap();
    let _ = render(&mut engine, 512, 128);
    // The edit moves the gain drop from 1000 to 2000.
    assert!(
        ui.replace_sequencer(sequencer(vec![gain(2000, 0.0)], 2))
            .is_ok()
    );
    let out = render(&mut engine, 2_048, 128);
    assert!(out[..1_488].iter().all(|&s| s == 1.0), "old event is gone");
    assert!(out[1_488..].iter().all(|&s| s == 0.0), "new event at 2000");
    assert_eq!(ui.collect_retired(), 0);
}

#[test]
fn an_older_sequencer_never_replaces_a_newer_one() {
    let mut graph = graph_with(constant(4096), false);
    graph.set_sequencer(sequencer(vec![gain(1000, 0.0)], 5));
    let (mut ui, mut engine) = create_engine(graph);
    ui.immediate(EngineCommand::Play).unwrap();
    assert!(ui.replace_sequencer(sequencer(Vec::new(), 4)).is_ok());
    let out = render(&mut engine, 2_048, 128);
    assert_eq!(out[999], 1.0);
    assert_eq!(out[1000], 0.0, "revision 5 kept playing");
}

#[test]
fn a_live_graph_swap_built_before_a_sequencer_update_keeps_the_update() {
    // The graph for an earlier edit (revision 2) reaches the callback after
    // an automation edit's sequencer (revision 3): in the same callback, or
    // one later. Either way revision 3 keeps playing.
    for same_callback in [true, false] {
        let mut graph = graph_with(constant(8192), false);
        graph.set_sequencer(sequencer(vec![gain(1000, 0.0)], 1));
        let (mut ui, mut engine) = create_engine(graph);
        ui.immediate(EngineCommand::Play).unwrap();
        let _ = render(&mut engine, 256, 128);
        let mut stale = graph_with(constant(8192), false);
        stale.set_sequencer(sequencer(vec![gain(1000, 0.0)], 2));
        assert!(
            ui.replace_sequencer(sequencer(vec![gain(3000, 0.0)], 3))
                .is_ok()
        );
        let mut rendered = 256;
        if !same_callback {
            let out = render(&mut engine, 128, 128);
            assert!(out.iter().all(|&s| s == 1.0));
            rendered += 128;
        }
        assert!(ui.replace_graph_live(stale, 9).is_ok());
        let out = render(&mut engine, 4_096, 128);
        // The crossfade is between equal signals, so it is level here.
        let drop = 3000 - rendered;
        assert!(
            out[..drop].iter().all(|&s| (s - 1.0).abs() < 1e-6),
            "same callback {same_callback}"
        );
        assert!(out[drop..].iter().all(|&s| s.abs() < 1e-6));
    }
}

/// Drive a sequencer the way the engine does (blocks of up to 128 frames,
/// cut at the next event) and check every event fires once, on its frame,
/// with every note ended. Returns the number of events dispatched.
fn drive_like_the_engine(sequencer: &mut ArrangementSequencer, end: u64) -> usize {
    use std::collections::HashSet;
    let mut held = HashSet::new();
    let mut dispatched = 0;
    let mut frame = 0;
    sequencer.chase(0, |_| {});
    while frame < end {
        if let Some(next) = sequencer.next_frame() {
            assert!(next >= frame, "event for {next} still waiting at {frame}");
        }
        sequencer.dispatch_until(frame, |command| {
            dispatched += 1;
            match command.engine_command().unwrap() {
                EngineCommand::NoteOn { node, note, .. } => {
                    assert!(held.insert((node, note)), "double NoteOn")
                }
                EngineCommand::NoteOff { node, note } => {
                    assert!(held.remove(&(node, note)), "NoteOff without NoteOn")
                }
                _ => {}
            }
        });
        let len = sequencer
            .next_frame()
            .map_or(128, |next| next.saturating_sub(frame).min(128));
        frame += len.max(1);
    }
    assert!(held.is_empty(), "{} notes left stuck", held.len());
    assert_eq!(sequencer.next_frame(), None, "events left unplayed");
    dispatched
}

#[test]
fn stress_80_tracks_of_32nd_notes_and_8_controller_lanes_for_5_minutes() {
    // 120 BPM at 48 kHz: a 1/32 note is 3000 frames, a 1/128 step 750.
    let total: u64 = 48_000 * 60 * 5;
    let mut events = Vec::new();
    for track in 0..80_u32 {
        let node = 100 + track;
        let mut at = u64::from(track) * 7;
        let mut index = 0_u64;
        while at + 3_000 <= total {
            let note = 36 + ((index + u64::from(track)) % 48) as u8;
            events.push((
                at,
                EngineCommand::NoteOn {
                    node,
                    note,
                    velocity: 100,
                },
            ));
            events.push((at + 2_999, EngineCommand::NoteOff { node, note }));
            at += 3_000;
            index += 1;
        }
    }
    for lane in 0..8_u32 {
        for step in 0..total / 750 {
            events.push((
                step * 750 + u64::from(lane),
                EngineCommand::ControlChange {
                    node: 100 + lane,
                    channel: 0,
                    controller: 1 + lane as u8,
                    value: (step % 128) as u8,
                },
            ));
        }
    }
    let expected = events.len();
    let schedule = ArrangementSchedule::new(events, Vec::new());
    let mut sequencer = ArrangementSequencer::new(&schedule);
    assert_eq!(drive_like_the_engine(&mut sequencer, total + 1), expected);
    assert!(expected > 800_000, "{expected}");
}

#[test]
fn a_burst_of_100_000_events_in_one_second_all_fire() {
    // Two events per frame on average: far past the old 1024-slot queue.
    let mut events = Vec::new();
    for i in 0..50_000_u64 {
        let at = i * 48_000 / 50_000;
        let note = (i % 100) as u8;
        let node = 1 + (i % 7) as u32;
        events.push((
            at,
            EngineCommand::NoteOn {
                node,
                note,
                velocity: 90,
            },
        ));
        events.push((at + 1, EngineCommand::NoteOff { node, note }));
    }
    let schedule = ArrangementSchedule::new(events, Vec::new());
    let mut sequencer = ArrangementSequencer::new(&schedule);
    assert_eq!(drive_like_the_engine(&mut sequencer, 48_002), 100_000);
}
