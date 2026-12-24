// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

type LocalLog = Arc<Mutex<Vec<(u8, u8, u8, u8)>>>;

#[derive(Debug, Default)]
struct LocalRecorder {
    messages: LocalLog,
}

impl daw_engine::instruments::Instrument for LocalRecorder {
    fn render(&mut self, _left: &mut [f32], _right: &mut [f32]) {}
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn pitch_bend(&mut self, _value: u16) {}
    fn control_change(&mut self, _controller: u8, _value: u8) {}
    fn program_change(&mut self, _program: u8) {}
    fn all_notes_off(&mut self) {}
    fn reset(&mut self) {}
    fn midi_message(&mut self, channel: u8, command: u8, data1: u8, data2: u8) {
        self.messages
            .lock()
            .unwrap()
            .push((channel, command, data1, data2));
    }
}

struct LocalFixture {
    studio: Studio,
    port_a: LiveMidiRouter,
    port_b: LiveMidiRouter,
    _controller: daw_engine::Controller,
    engine: daw_engine::RenderEngine,
    messages: LocalLog,
}

fn local_fixture() -> LocalFixture {
    let messages: LocalLog = Arc::new(Mutex::new(Vec::new()));
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Follow-up regression", Tempo::from_bpm(120.0).unwrap());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.midi_mpe_recording = true;
    studio.next_id = 10;
    studio.sync_live_midi();
    let node = Studio::track_midi_node(1).unwrap();
    let mut builder = GraphBuilder::new(48_000);
    let mut spec = NodeSpec::midi(node);
    spec.source = Source::SoundFont {
        instrument: Box::new(LocalRecorder {
            messages: Arc::clone(&messages),
        }),
    };
    builder.add_node(spec).add_node(NodeSpec::master(9));
    builder.route(node, 9, 1.0);
    let (controller, engine) = daw_engine::create_engine(builder.build().unwrap());
    let shared = studio.midi_live.clone();
    *shared.sender.lock().unwrap() = Some(controller.live_midi_sender());
    let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
    for channel in 1..16 {
        targets.lock().unwrap()[channel] = (node, 1);
    }
    let port_a = LiveMidiRouter::with_port(
        shared.clone(),
        "Port A".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let port_b = LiveMidiRouter::with_port(
        shared,
        "Port B".into(),
        targets,
        Arc::new(AtomicBool::new(true)),
    );
    LocalFixture {
        studio,
        port_a,
        port_b,
        _controller: controller,
        engine,
        messages,
    }
}

fn process_local_at(fixture: &mut LocalFixture, now: u64) {
    let mut out = [0.0_f32; 1024];
    fixture.engine.process_interleaved_at(&mut out, 2, now);
}

#[test]
fn ordered_control_route_lookups_require_the_matching_transaction_sequence() {
    let shared = LiveMidiShared::default();
    let port: Arc<str> = Arc::from("Port B");
    shared.record_control_route(&port, 100, 7, 1, 1, 11, 2, 2);
    shared.record_control_route(&port, 100, 8, 1, 1, 11, 3, 2);
    assert_eq!(
        shared.take_control_routes_at(&port, 100, Some(7), 1, 1, 11),
        vec![(2, 2)]
    );
    assert_eq!(
        shared.take_control_routes_at(&port, 100, Some(8), 1, 1, 11),
        vec![(3, 2)]
    );
    assert!(
        shared
            .take_control_routes_at(&port, 100, Some(7), 1, 1, 11)
            .is_empty()
    );
}

#[test]
fn editor_output_route_change_lifts_saved_sustain_and_retries_failed_release() {
    for fail_first in [false, true] {
        let mut fixture = local_fixture();
        fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
            port: "Out A".into(),
            channel: 2,
            return_input: None,
            return_offset_ms: 0.0,
        });
        test_hardware_begin();
        let base = live_clock_ns();
        for (event, at) in [
            (
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100,
                },
                base,
            ),
            (
                MidiInputEvent::Sustain {
                    channel: 1,
                    value: 127,
                },
                base + 100_000_000,
            ),
            (
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
                base + 200_000_000,
            ),
        ] {
            let routed = fixture.port_a.route(event, at);
            assert!(routed.delivered, "{event:?}");
            fixture.studio.apply_routed_midi(routed);
        }
        let _ = test_hardware_take();
        test_hardware_begin();
        if fail_first {
            test_hardware_fail_port("Out A", true);
        }
        let current = fixture.studio.project.tracks[0].midi_out.clone();
        fixture.studio.midi_commit_out_route(
            1,
            current,
            MidiOutRoute {
                port: "Out B".into(),
                channel: 5,
                return_input: None,
                return_offset_ms: 0.0,
            },
        );
        if fail_first {
            assert!(
                fixture.studio.midi_pending_output_panics.contains("Out A"),
                "failed release obligation must be retained"
            );
            assert!(
                fixture
                    .studio
                    .midi_external_held
                    .values()
                    .any(|(port, _)| port == "Out A"),
                "failed output panic must keep the saved obligations"
            );
            test_hardware_fail_port("Out A", false);
            fixture.studio.midi_output_panic_retry_at = None;
            fixture.studio.midi_retry_output_panics();
        } else {
            assert!(fixture.studio.midi_pending_output_panics.is_empty());
        }
        let sink = test_hardware_take();
        let pedal_up = sink
            .iter()
            .position(|(port, channel, event)| {
                port == "Out A"
                    && *channel == 2
                    && *event
                        == MidiInputEvent::Sustain {
                            channel: 2,
                            value: 0,
                        }
            })
            .unwrap_or_else(|| panic!("original output must receive pedal-up: {sink:?}"));
        let emergency = sink
            .iter()
            .position(|(port, channel, event)| {
                port == "Out A"
                    && *channel == 2
                    && *event == MidiInputEvent::AllNotesOff { channel: 2 }
            })
            .unwrap_or_else(|| panic!("original output must receive emergency silence: {sink:?}"));
        assert!(
            pedal_up < emergency,
            "pedal-up must precede All Notes Off (fail_first={fail_first}): {sink:?}"
        );
        assert!(
            sink.iter()
                .all(|(port, _, _)| port != "Out B" && port != "Out A New"),
            "new route must not receive the old output's panic: {sink:?}"
        );
        assert!(
            !fixture
                .studio
                .midi_external_held
                .values()
                .any(|(port, _)| port == "Out A"),
            "successful panic retires the original obligations"
        );
        assert!(fixture.studio.midi_pending_output_panics.is_empty());
    }
}

#[test]
fn stateful_midi_controllers_are_not_replayed_as_scalar_restore_values() {
    let mut fixture = local_fixture();
    let base = live_clock_ns();
    for (event, offset) in [
        (
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 101,
                value: 0,
            },
            0,
        ),
        (
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 100,
                value: 0,
            },
            100_000,
        ),
        (
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 6,
                value: 12,
            },
            200_000,
        ),
    ] {
        let routed = fixture.port_a.route(event, base + offset);
        assert!(routed.delivered, "{event:?}");
    }
    let b_note = fixture.port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        base + 300_000,
    );
    assert!(b_note.delivered);
    process_local_at(&mut fixture, base + 10_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    let setup = log
        .iter()
        .position(|event| *event == (1, 0xB0, 6, 12))
        .expect("RPN data entry reached the destination");
    let note = log
        .iter()
        .position(|event| *event == (1, 0x90, 60, 100))
        .expect("new owner note reached destination");
    assert!(
        log[setup + 1..note]
            .iter()
            .all(|&(_, command, controller, _)| {
                command != 0xB0 || !matches!(controller, 0 | 6 | 32 | 38 | 96..=101 | 120..=127)
            }),
        "ownership restoration replayed stateful controllers: {:?}",
        &log[setup + 1..note]
    );
    assert!(
        !log[setup + 1..note].is_empty(),
        "restore still runs for ordinary expression state"
    );
}

#[test]
fn selection_changes_keep_destination_controller_bookkeeping() {
    let mut fixture = local_fixture();
    fixture
        .studio
        .project
        .tracks
        .push(Track::new(2, "Other", TrackKind::Midi));
    fixture.studio.sync_live_midi();
    let restore_sender = |fixture: &mut LocalFixture| {
        let sender = fixture._controller.live_midi_sender();
        *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender);
    };
    restore_sender(&mut fixture);
    let base = live_clock_ns();
    let first = fixture.port_a.route(
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 11,
            value: 0,
        },
        base,
    );
    assert!(first.delivered);
    fixture.studio.selected_track = Some(2);
    fixture.studio.sync_live_midi();
    restore_sender(&mut fixture);
    fixture.studio.selected_track = Some(1);
    fixture.studio.sync_live_midi();
    restore_sender(&mut fixture);
    let note = fixture.port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        base + 100_000,
    );
    assert!(note.delivered);
    process_local_at(&mut fixture, base + 10_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    let restore = log
        .iter()
        .position(|event| *event == (1, 0xB0, 11, 127))
        .expect("new owner must neutralize the surviving CC11=0 on the destination");
    let note_at = log
        .iter()
        .position(|event| *event == (1, 0x90, 60, 100))
        .expect("new owner note");
    assert!(restore < note_at, "{log:?}");
}

#[test]
fn active_and_retrospective_takes_include_synthetic_controller_restores() {
    let mut fixture = local_fixture();
    let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    fixture.studio.midi_take = Some(take);
    let base = live_clock_ns();
    let apply =
        |fixture: &mut LocalFixture, which: u8, event: MidiInputEvent, time: u64, frame: u64| {
            let ok = if which == 0 {
                fixture.port_a.route_ordered(event, time)
            } else {
                fixture.port_b.route_ordered(event, time)
            };
            assert!(ok, "{event:?}");
            fixture.studio.playhead_frame = frame;
            fixture.studio.poll_midi_events();
            let sender = fixture._controller.live_midi_sender();
            *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender);
        };
    apply(
        &mut fixture,
        0,
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 11,
            value: 0,
        },
        base,
        0,
    );
    apply(
        &mut fixture,
        1,
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        base + 100_000_000,
        4_800,
    );
    apply(
        &mut fixture,
        1,
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        base + 200_000_000,
        9_600,
    );
    apply(
        &mut fixture,
        0,
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 90,
        },
        base + 300_000_000,
        14_400,
    );
    apply(
        &mut fixture,
        0,
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 64,
        },
        base + 400_000_000,
        19_200,
    );
    fixture.studio.playhead_frame = 24_000;
    fixture.studio.finish_midi_take();
    let ClipKind::Midi(recorded) = &fixture.studio.project.tracks[0].clips[0].kind else {
        panic!("recorded clip")
    };
    let recorded = recorded.clone();
    let tick_b = fixture.studio.tick_at_frame(4_800);
    let tick_a = fixture.studio.tick_at_frame(14_400);
    let lane = recorded
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
        .expect("recorded member CC11 lane");
    let raw_at = |tick: i64| ControllerTarget::Cc(11).to_raw(lane.value_at(tick).unwrap());
    assert_eq!(
        raw_at(tick_b - 1),
        0,
        "A's CC11=0 holds until B's transition"
    );
    assert_eq!(raw_at(tick_b), 127, "B must be neutralized before its note");
    assert_eq!(
        raw_at(tick_a - 1),
        127,
        "B's restored CC11=127 holds until A returns"
    );
    assert_eq!(
        raw_at(tick_a),
        0,
        "returning A restores its CC11=0 before its note"
    );
    process_local_at(&mut fixture, base + 500_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    let b_note = log
        .iter()
        .position(|event| *event == (1, 0x90, 60, 100))
        .expect("B note");
    let b_restore = log[..b_note]
        .iter()
        .rposition(|event| *event == (1, 0xB0, 11, 127))
        .expect("B controller restore before note");
    let a_note = log
        .iter()
        .position(|event| *event == (1, 0x90, 64, 90))
        .expect("A return note");
    let a_restore = log[..a_note]
        .iter()
        .rposition(|event| *event == (1, 0xB0, 11, 0))
        .expect("A controller restore before note");
    assert!(
        b_restore < b_note && b_note < a_restore && a_restore < a_note,
        "{log:?}"
    );

    fixture.studio.selected_track = Some(1);
    let (bytes, _) = fixture.studio.midi_export_bytes(true).unwrap();
    let imported = daw_core::import_midi(&bytes).unwrap();
    let track = imported
        .tracks
        .iter()
        .find(|track| track.channel == 1)
        .expect("exported member channel 1");
    let exported_lane = track
        .clip
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(11))
        .expect("exported CC11 lane");
    for (tick, expected) in [
        (tick_b - 1, 0),
        (tick_b, 127),
        (tick_a - 1, 127),
        (tick_a, 0),
    ] {
        assert_eq!(
            ControllerTarget::Cc(11).to_raw(exported_lane.value_at(tick).unwrap()),
            expected,
            "exported synthetic restoration must step at {tick}"
        );
    }

    let mut capture = Studio::with_sample_rate(48_000);
    capture.project = Project::new("Capture restore", Tempo::from_bpm(120.0).unwrap());
    capture
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    capture.selected_track = Some(1);
    capture.midi_mpe_recording = true;
    capture.next_id = 10;
    capture.sync_live_midi();
    capture.midi_live = fixture.studio.midi_live.clone();
    capture.capture_recent_midi(base + 500_000_000);
    let ClipKind::Midi(captured) = &capture.project.tracks[0].clips[0].kind else {
        panic!("retrospective clip")
    };
    let captured_lane = captured
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
        .expect("retrospective member CC11 lane");
    for (tick, expected) in [
        (tick_b - 1, 0),
        (tick_b, 127),
        (tick_a - 1, 127),
        (tick_a, 0),
    ] {
        assert_eq!(
            ControllerTarget::Cc(11).to_raw(captured_lane.value_at(tick).unwrap()),
            expected,
            "captured synthetic restoration must step at {tick}"
        );
    }
}

#[test]
fn repeated_pedal_held_timbre_tail_survives_a_new_owner_note() {
    let mut fixture = local_fixture();
    let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    fixture.studio.midi_take = Some(take);
    let base = live_clock_ns();
    let apply =
        |fixture: &mut LocalFixture, which: u8, event: MidiInputEvent, at: u64, frame: u64| {
            let ok = if which == 0 {
                fixture.port_a.route_ordered(event, base + at)
            } else {
                fixture.port_b.route_ordered(event, base + at)
            };
            assert!(ok, "{event:?}");
            fixture.studio.playhead_frame = frame;
            fixture.studio.poll_midi_events();
            let sender = fixture._controller.live_midi_sender();
            *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender);
        };
    apply(
        &mut fixture,
        0,
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        0,
        0,
    );
    apply(
        &mut fixture,
        0,
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
        100_000_000,
        2_400,
    );
    apply(
        &mut fixture,
        0,
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        200_000_000,
        4_800,
    );
    apply(
        &mut fixture,
        0,
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 74,
            value: 100,
        },
        300_000_000,
        7_200,
    );
    apply(
        &mut fixture,
        0,
        MidiInputEvent::Sustain {
            channel: 1,
            value: 0,
        },
        400_000_000,
        9_600,
    );
    apply(
        &mut fixture,
        1,
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        },
        500_000_000,
        12_000,
    );
    apply(
        &mut fixture,
        1,
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
        600_000_000,
        14_400,
    );
    apply(
        &mut fixture,
        1,
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 64,
        },
        700_000_000,
        16_800,
    );
    apply(
        &mut fixture,
        1,
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 74,
            value: 100,
        },
        800_000_000,
        19_200,
    );
    apply(
        &mut fixture,
        1,
        MidiInputEvent::Sustain {
            channel: 1,
            value: 0,
        },
        900_000_000,
        21_600,
    );
    fixture.studio.playhead_frame = 24_000;
    fixture.studio.finish_midi_take();
    let ClipKind::Midi(recorded) = &fixture.studio.project.tracks[0].clips[0].kind else {
        panic!("recorded clip")
    };
    let lane = recorded
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(74) && lane.midi_channel == Some(1))
        .expect("member CC74 tail lane");
    let ticks: Vec<(i64, u16)> = lane
        .points
        .iter()
        .map(|point| {
            (
                point.time.ticks(),
                ControllerTarget::Cc(74).to_raw(point.value),
            )
        })
        .filter(|(_, raw)| *raw == 100)
        .collect();
    assert!(
        ticks.len() >= 2,
        "both sustained-tail CC74=100 gestures must be recorded: {:?}",
        lane.points
    );
    assert!(
        ticks[0].0 < ticks[1].0,
        "repeated tail gesture must land at its own later tick: {ticks:?}"
    );
}

#[test]
fn retrospective_release_from_another_track_does_not_pollute_track_a() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Capture isolation", Tempo::from_bpm(120.0).unwrap());
    studio
        .project
        .tracks
        .push(Track::new(1, "A", TrackKind::Midi));
    studio
        .project
        .tracks
        .push(Track::new(2, "B", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.midi_mpe_recording = true;
    studio.next_id = 10;
    studio.sync_live_midi();
    let node_a = Studio::track_midi_node(1).unwrap();
    let node_b = Studio::track_midi_node(2).unwrap();
    let shared = studio.midi_live.clone();
    let targets_a = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
    let targets_b = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
    for channel in 1..16 {
        targets_a.lock().unwrap()[channel] = (node_a, 1);
        targets_b.lock().unwrap()[channel] = (node_b, 2);
    }
    let mut port_p = LiveMidiRouter::with_port(
        shared.clone(),
        "Port P".into(),
        targets_a,
        Arc::new(AtomicBool::new(true)),
    );
    let mut port_q = LiveMidiRouter::with_port(
        shared,
        "Port Q".into(),
        targets_b,
        Arc::new(AtomicBool::new(true)),
    );
    port_p.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        0,
    );
    port_p.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
        100_000_000,
    );
    port_p.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        150_000_000,
    );
    studio.selected_track = Some(2);
    studio.sync_live_midi();
    port_q.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 0,
        },
        200_000_000,
    );
    port_q.route(
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 121,
            value: 0,
        },
        220_000_000,
    );
    studio.selected_track = Some(1);
    studio.sync_live_midi();
    studio.capture_recent_midi(400_000_000);
    let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
        panic!("captured A clip")
    };
    assert_eq!(midi.notes.len(), 1, "A note should still be captured");
    let sustain = midi
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
        .expect("A sustain lane");
    assert!(
        sustain
            .points
            .iter()
            .all(|point| { ControllerTarget::Cc(64).to_raw(point.value) == 127 }),
        "Q's pedal-up leaked into A's lane: {:?}",
        sustain.points
    );
}
#[test]
fn manual_panic_invalidates_stale_ordered_notices_before_recording_or_hardware() {
    let mut fixture = local_fixture();
    fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
        port: "Out A".into(),
        channel: 2,
        return_input: None,
        return_offset_ms: 0.0,
    });
    test_hardware_begin();
    let base = live_clock_ns();
    for index in 0..300u64 {
        assert!(fixture.port_a.route_ordered(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100
            },
            base + index * 1_000,
        ));
    }
    fixture.studio.midi_release_held_notes();
    let _ = test_hardware_take();
    test_hardware_begin();
    let fresh = base + 5_000_000;
    assert!(fixture.port_a.route_ordered(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 90
        },
        fresh,
    ));
    fixture.studio.poll_midi_events();
    let sink = test_hardware_take();
    assert_eq!(
        sink,
        vec![(
            "Out A".to_owned(),
            2,
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 90
            }
        )],
        "manual panic must discard >256 stale notices and keep the fresh one"
    );
}

#[test]
fn cross_track_retrigger_closes_a_and_does_not_record_new_note_on_a() {
    let mut fixture = local_fixture();
    fixture
        .studio
        .project
        .tracks
        .push(Track::new(2, "B", TrackKind::Midi));
    let node_a = Studio::track_midi_node(1).unwrap();
    let node_b = Studio::track_midi_node(2).unwrap();
    fixture.studio.selected_track = Some(1);
    fixture.studio.sync_live_midi();
    let restore_sender = |fixture: &mut LocalFixture| {
        let sender = fixture._controller.live_midi_sender();
        *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender);
    };
    restore_sender(&mut fixture);
    let base = live_clock_ns();
    fixture.port_a.targets.lock().unwrap()[1] = (node_a, 1);
    assert!(
        fixture
            .port_a
            .route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 90
                },
                base,
            )
            .delivered
    );
    fixture.studio.selected_track = Some(2);
    fixture.studio.sync_live_midi();
    restore_sender(&mut fixture);
    fixture.port_a.targets.lock().unwrap()[1] = (node_b, 2);
    assert!(
        fixture
            .port_a
            .route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100
                },
                base + 100_000_000,
            )
            .delivered
    );
    fixture.studio.selected_track = Some(1);
    fixture.studio.sync_live_midi();
    restore_sender(&mut fixture);
    let expected_duration = fixture.studio.tick_at_frame(4_800);
    fixture.studio.capture_recent_midi(base + 500_000_000);
    let ClipKind::Midi(midi) = &fixture.studio.project.tracks[0].clips[0].kind else {
        panic!("captured A clip")
    };
    assert_eq!(midi.notes.len(), 1, "A must not receive B's retrigger");
    let duration = midi.notes[0].duration.ticks();
    assert!(
        duration.abs_diff(expected_duration) <= 2,
        "A note must close at the synthetic NoteOff ({expected_duration} ticks), got {duration}"
    );
}

#[test]
fn active_take_filters_multi_destination_resets_to_its_node() {
    for panic in [false, true] {
        let mut fixture = local_fixture();
        fixture
            .studio
            .project
            .tracks
            .push(Track::new(2, "B", TrackKind::Midi));
        let node_a = Studio::track_midi_node(1).unwrap();
        let node_b = Studio::track_midi_node(2).unwrap();
        fixture.studio.selected_track = Some(1);
        fixture.studio.sync_live_midi();
        let restore_sender = |fixture: &mut LocalFixture| {
            let sender = fixture._controller.live_midi_sender();
            *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender);
        };
        restore_sender(&mut fixture);
        let targets = Arc::clone(&fixture.port_a.targets);
        targets.lock().unwrap()[1] = (node_a, 1);
        let base = live_clock_ns();
        assert!(
            fixture
                .port_a
                .route(
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 100
                    },
                    base,
                )
                .delivered
        );
        let mut take = MidiTake::new(2, 0, 48_000, fixture.studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        fixture.studio.midi_take = Some(take);
        fixture.studio.selected_track = Some(2);
        fixture.studio.sync_live_midi();
        restore_sender(&mut fixture);
        targets.lock().unwrap()[1] = (node_b, 2);
        let mut at = base + 100_000;
        let mut apply = |fixture: &mut LocalFixture, event: MidiInputEvent, frame: u64| {
            let routed = fixture.port_b.route(event, at);
            assert!(routed.delivered, "{event:?}");
            fixture.studio.playhead_frame = frame;
            fixture.studio.apply_routed_midi(routed);
            at += 100_000;
        };
        apply(
            &mut fixture,
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            4_800,
        );
        apply(
            &mut fixture,
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 11,
                value: 0,
            },
            9_600,
        );
        let routed = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            at,
        );
        assert!(routed.delivered);
        fixture.studio.playhead_frame = 14_400;
        fixture.studio.apply_routed_midi(routed);
        at += 100_000;
        let reset = if panic {
            MidiInputEvent::AllNotesOff { channel: 1 }
        } else {
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 121,
                value: 0,
            }
        };
        let routed = fixture.port_a.route(reset, at);
        assert!(routed.delivered);
        fixture.studio.playhead_frame = 19_200;
        fixture.studio.apply_routed_midi(routed);
        fixture.studio.playhead_frame = 24_000;
        fixture.studio.finish_midi_take();
        let ClipKind::Midi(recorded) = &fixture.studio.project.tracks[1].clips[0].kind else {
            panic!("recorded B clip")
        };
        let q_lane = recorded
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
            .expect("Q recorded CC11 lane on effective 1");
        assert!(
            q_lane
                .points
                .iter()
                .all(|point| { ControllerTarget::Cc(11).to_raw(point.value) == 0 }),
            "P's reset (panic={panic}) must not reset Q's effective channel 1: {:?}",
            q_lane.points
        );
    }
}

#[test]
fn failed_ordinary_hardware_releases_keep_obligations_for_retry() {
    for release in 0..3u8 {
        let mut fixture = local_fixture();
        fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
            port: "Out A".into(),
            channel: 2,
            return_input: None,
            return_offset_ms: 0.0,
        });
        test_hardware_begin();
        let base = live_clock_ns();
        let mut initial = vec![(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            0,
        )];
        if release != 0 {
            initial.push((
                MidiInputEvent::Sustain {
                    channel: 1,
                    value: 127,
                },
                100_000,
            ));
            initial.push((
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
                200_000,
            ));
        }
        for (event, offset) in initial {
            let routed = fixture.port_a.route(event, base + offset);
            assert!(routed.delivered, "{event:?}");
            fixture.studio.apply_routed_midi(routed);
        }
        let _ = test_hardware_take();
        test_hardware_begin();
        test_hardware_fail_port("Out A", true);
        let event = match release {
            0 => MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            1 => MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            },
            _ => MidiInputEvent::ControlChange {
                channel: 1,
                controller: 121,
                value: 0,
            },
        };
        let routed = fixture.port_a.route(event, base + 300_000);
        assert!(routed.delivered, "{event:?}");
        fixture.studio.apply_routed_midi(routed);
        assert!(
            fixture.studio.midi_pending_output_panics.contains("Out A"),
            "release {release} failure must register retry"
        );
        assert!(
            fixture
                .studio
                .midi_external_held
                .values()
                .any(|(port, _)| port == "Out A"),
            "release {release} failure must retain saved output obligations"
        );
        test_hardware_fail_port("Out A", false);
        fixture.studio.midi_output_panic_retry_at = None;
        fixture.studio.midi_retry_output_panics();
        let sink = test_hardware_take();
        assert!(
            sink.iter().any(|(port, channel, sent)| {
                port == "Out A"
                    && *channel == 2
                    && *sent
                        == MidiInputEvent::Sustain {
                            channel: 2,
                            value: 0,
                        }
            }),
            "release {release} retry missing pedal-up: {sink:?}"
        );
        assert!(
            sink.iter().any(|(port, channel, sent)| {
                port == "Out A"
                    && *channel == 2
                    && *sent == MidiInputEvent::AllNotesOff { channel: 2 }
            }),
            "release {release} retry missing emergency silence: {sink:?}"
        );
        assert!(
            !fixture
                .studio
                .midi_external_held
                .values()
                .any(|(port, _)| port == "Out A")
        );
        assert!(fixture.studio.midi_pending_output_panics.is_empty());
    }
}

#[test]
fn armed_retrospective_copy_keeps_synthetic_controller_restoration() {
    let mut fixture = local_fixture();
    fixture
        .studio
        .project
        .tracks
        .push(Track::new(2, "Armed", TrackKind::Midi));
    fixture.studio.project.tracks[1].armed = true;
    fixture.studio.selected_track = Some(1);
    fixture.studio.sync_live_midi();
    let restore_sender = |fixture: &mut LocalFixture| {
        let sender = fixture._controller.live_midi_sender();
        *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender);
    };
    restore_sender(&mut fixture);
    let base = live_clock_ns();
    assert!(
        fixture
            .port_a
            .route(
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 11,
                    value: 0
                },
                base,
            )
            .delivered
    );
    assert!(
        fixture
            .port_b
            .route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100
                },
                base + 100_000_000,
            )
            .delivered
    );
    fixture.studio.selected_track = Some(2);
    fixture.studio.sync_live_midi();
    restore_sender(&mut fixture);
    fixture.studio.capture_recent_midi(base + 500_000_000);
    let ClipKind::Midi(midi) = &fixture.studio.project.tracks[1].clips[0].kind else {
        panic!("armed retrospective clip")
    };
    let lane = midi
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
        .expect("armed copy CC11 lane");
    assert!(
        lane.points
            .iter()
            .any(|point| { ControllerTarget::Cc(11).to_raw(point.value) == 127 }),
        "armed copy missed synthetic CC11=127 restoration: {:?}",
        lane.points
    );
}

#[test]
fn cc121_preserves_untouched_cc7_for_next_owner_restoration() {
    let mut fixture = local_fixture();
    let base = live_clock_ns();
    assert!(
        fixture
            .port_a
            .route(
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 7,
                    value: 0
                },
                base,
            )
            .delivered
    );
    assert!(
        fixture
            .port_a
            .route(
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 121,
                    value: 0
                },
                base + 100_000,
            )
            .delivered
    );
    assert!(
        fixture
            .port_b
            .route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100
                },
                base + 200_000,
            )
            .delivered
    );
    process_local_at(&mut fixture, base + 10_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    let restore = log
        .iter()
        .position(|event| *event == (1, 0xB0, 7, 100))
        .expect("CC121 must not forget destination CC7=0; next owner needs CC7=100 rest");
    let note = log
        .iter()
        .position(|event| *event == (1, 0x90, 60, 100))
        .expect("new owner note");
    assert!(restore < note, "{log:?}");
}

#[test]
fn recovery_and_manual_panic_close_hardware_and_active_take() {
    for manual in [false, true] {
        let mut fixture = local_fixture();
        fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
            port: "Out A".into(),
            channel: 2,
            return_input: None,
            return_offset_ms: 0.0,
        });
        test_hardware_begin();
        let base = live_clock_ns();
        let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        fixture.studio.midi_take = Some(take);
        fixture.studio.playhead_frame = 0;
        assert!(fixture.port_a.route_ordered(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            base,
        ));
        fixture.studio.poll_midi_events();
        let sender = fixture._controller.live_midi_sender();
        *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender.clone());
        let sink = test_hardware_take();
        assert!(sink.iter().any(|(port, channel, event)| {
            port == "Out A"
                && *channel == 2
                && *event
                    == MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 100,
                    }
        }));
        assert!(
            fixture
                .studio
                .midi_take
                .as_ref()
                .unwrap()
                .holds_port_note("Port A", 1, 60,)
        );
        assert!(!fixture.studio.midi_external_held.is_empty());
        fixture.studio.playhead_frame = 4_800;
        test_hardware_begin();
        if manual {
            fixture.studio.midi_release_held_notes();
        } else {
            let mut filled = 0usize;
            while sender.send(TimedLiveMidi {
                time_ns: 0,
                node: 99,
                channel: 0,
                message: daw_engine::live_plugin::LiveMidiMessage::NoteOff(0),
                generation: 0,
                delivery_id: 0,
            }) {
                filled += 1;
                assert!(filled <= daw_engine::LIVE_MIDI_CAPACITY);
            }
            assert!(filled > 0 && filled <= daw_engine::LIVE_MIDI_CAPACITY);
            assert!(fixture.port_a.route_ordered(
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
                base + 100_000_000,
            ));
            fixture.studio.poll_midi_events();
        }
        assert!(
            fixture.studio.midi_take.as_ref().unwrap().held.is_empty(),
            "manual={manual}: panic/recovery must close held recorded notes"
        );
        assert!(
            fixture.studio.midi_external_held.is_empty(),
            "manual={manual}: hardware obligations must be retired"
        );
        assert!(fixture.studio.midi_pending_output_panics.is_empty());
        let sink = test_hardware_take();
        assert!(
            sink.iter().any(|(port, _, event)| {
                port == "Out A"
                    && matches!(
                        event,
                        MidiInputEvent::Sustain { value: 0, .. }
                            | MidiInputEvent::AllNotesOff { .. }
                    )
            }),
            "manual={manual}: recovered output must be silenced: {sink:?}"
        );
        fixture.studio.playhead_frame = 9_600;
        let panic_tick = fixture.studio.tick_at_frame(4_800);
        let finish_tick = fixture.studio.tick_at_frame(9_600);
        fixture.studio.finish_midi_take();
        let ClipKind::Midi(midi) = &fixture.studio.project.tracks[0].clips[0].kind else {
            panic!("expected recorded clip")
        };
        let note = midi
            .notes
            .iter()
            .find(|note| note.pitch == 60)
            .expect("note");
        assert!(
            note.duration.ticks() <= panic_tick && note.duration.ticks() < finish_tick,
            "manual={manual}: held note must close at recovery/panic, not take finish: {note:?}"
        );
    }
}

#[test]
fn fenced_restoration_keeps_controller_dirty_for_next_owner() {
    use daw_engine::LIVE_MIDI_CAPACITY;
    let shared = LiveMidiShared::default();
    shared.mpe_recording.store(true, Ordering::Release);
    let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
    targets.lock().unwrap()[1] = (2, 1);
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::midi(2))
        .add_node(NodeSpec::master(9))
        .route(2, 9, 1.0);
    let (initial_controller, _initial_engine) = daw_engine::create_engine(builder.build().unwrap());
    let sender = initial_controller.live_midi_sender();
    *shared.sender.lock().unwrap() = Some(sender.clone());
    let mut port_a = LiveMidiRouter::with_port(
        shared.clone(),
        "Port A".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let mut port_b = LiveMidiRouter::with_port(
        shared.clone(),
        "Port B".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let base = live_clock_ns();
    let first = port_a.route(
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 7,
            value: 0,
        },
        base,
    );
    assert!(first.delivered);
    // P's fresh binding used 4 messages (3 expression restores + CC7=0).
    for _ in 0..(LIVE_MIDI_CAPACITY - 8) {
        assert!(sender.send(TimedLiveMidi {
            time_ns: 0,
            node: 99,
            channel: 0,
            message: daw_engine::live_plugin::LiveMidiMessage::NoteOff(0),
            generation: 0,
            delivery_id: 0,
        }));
    }
    // Leave exactly 4 slots: B's 3 expression restores + CC7=100 fit,
    // but its NoteOn is rejected and schedules recovery.
    let failed = port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        base + 100_000,
    );
    assert!(!failed.delivered, "NoteOn must be the failing message");
    let mut studio = Studio::with_sample_rate(48_000);
    studio.midi_live = shared.clone();
    studio.midi_pending_panics.insert(2);
    studio.midi_retry_panics();
    // A fresh sender models the post-fence ring: all queued old-generation
    // restorations are gone. The next owner must still emit CC7=100.
    let messages: LocalLog = Arc::new(Mutex::new(Vec::new()));
    let mut builder = GraphBuilder::new(48_000);
    let mut spec = NodeSpec::midi(2);
    spec.source = Source::SoundFont {
        instrument: Box::new(LocalRecorder {
            messages: Arc::clone(&messages),
        }),
    };
    builder
        .add_node(spec)
        .add_node(NodeSpec::master(9))
        .route(2, 9, 1.0);
    let (final_controller, mut final_engine) = daw_engine::create_engine(builder.build().unwrap());
    *shared.sender.lock().unwrap() = Some(final_controller.live_midi_sender());
    let mut port_c = LiveMidiRouter::with_port(
        shared,
        "Port C".into(),
        targets,
        Arc::new(AtomicBool::new(true)),
    );
    let next = port_c.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        base + 200_000,
    );
    assert!(next.delivered);
    let mut out = [0.0_f32; 1024];
    final_engine.process_interleaved_at(&mut out, 2, base + 10_000_000);
    let log = messages.lock().unwrap().clone();
    let restore = log
        .iter()
        .position(|event| *event == (1, 0xB0, 7, 100))
        .expect("post-fence owner must restore CC7=100");
    let note = log
        .iter()
        .position(|event| *event == (1, 0x90, 60, 100))
        .expect("post-fence note");
    assert!(restore < note, "{log:?}");
}

#[test]
fn failed_member_noteon_delivery_is_not_retrospectively_captured() {
    use daw_engine::LIVE_MIDI_CAPACITY;
    let node = Studio::track_midi_node(1).unwrap();
    for saturated in [false, true] {
        let mut fixture = local_fixture();
        let base = live_clock_ns();
        if saturated {
            let sender = fixture._controller.live_midi_sender();
            for _ in 0..LIVE_MIDI_CAPACITY {
                assert!(sender.send(TimedLiveMidi {
                    time_ns: 0,
                    node: 99,
                    channel: 0,
                    message: daw_engine::live_plugin::LiveMidiMessage::NoteOff(0),
                    generation: 0,
                    delivery_id: 0,
                }));
            }
        }
        let routed = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            base,
        );
        assert_eq!(routed.delivered, !saturated);
        let captured = fixture
            .studio
            .midi_live
            .capture
            .lock()
            .unwrap()
            .history
            .for_node(node, base + 500_000_000);
        let captured_notes = captured
            .iter()
            .filter(|event| {
                matches!(
                    event.message,
                    daw_engine::live_plugin::LiveMidiMessage::NoteOn(..)
                )
            })
            .count();
        if saturated {
            assert_eq!(
                captured_notes, 0,
                "failed delivery must not enter retrospective capture: {captured:?}"
            );
        } else {
            assert_eq!(captured_notes, 1, "control delivery must be captured");
        }
    }
}

#[test]
fn cross_track_retrigger_releases_the_original_hardware_output() {
    let mut fixture = local_fixture();
    let node_a = Studio::track_midi_node(1).unwrap();
    fixture
        .studio
        .project
        .tracks
        .push(Track::new(2, "B", TrackKind::Midi));
    let node_b = Studio::track_midi_node(2).unwrap();
    fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
        port: "Out A".into(),
        channel: 2,
        return_input: None,
        return_offset_ms: 0.0,
    });
    fixture.studio.project.tracks[1].midi_out = Some(MidiOutRoute {
        port: "Out B".into(),
        channel: 5,
        return_input: None,
        return_offset_ms: 0.0,
    });
    test_hardware_begin();
    let targets = Arc::clone(&fixture.port_a.targets);
    targets.lock().unwrap()[1] = (node_a, 1);
    let base = live_clock_ns();
    let first = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        base,
    );
    assert!(first.delivered);
    fixture.studio.apply_routed_midi(first);
    let sink = test_hardware_take();
    assert!(sink.iter().any(|(port, _, event)| {
        port == "Out A" && matches!(event, MidiInputEvent::NoteOn { note: 60, .. })
    }));
    test_hardware_begin();
    targets.lock().unwrap()[1] = (node_b, 2);
    let retrigger = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        base + 100_000_000,
    );
    assert!(retrigger.delivered);
    fixture.studio.apply_routed_midi(retrigger);
    let sink = test_hardware_take();
    let old_off = sink
        .iter()
        .position(|(port, channel, event)| {
            port == "Out A"
                && *channel == 2
                && *event
                    == MidiInputEvent::NoteOff {
                        channel: 1,
                        note: 60,
                    }
        })
        .expect("retrigger must release the original hardware output");
    let new_on = sink
        .iter()
        .position(|(port, channel, event)| {
            port == "Out B"
                && *channel == 5
                && *event
                    == MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 100,
                    }
        })
        .expect("retrigger must sound on the new hardware output");
    assert!(old_off < new_on, "{sink:?}");
    test_hardware_begin();
    let off = fixture.port_a.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        base + 200_000_000,
    );
    assert!(off.delivered);
    fixture.studio.apply_routed_midi(off);
    let sink = test_hardware_take();
    assert!(sink.iter().any(|(port, channel, event)| {
        port == "Out B"
            && *channel == 5
            && *event
                == MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                }
    }));
    assert!(fixture.studio.midi_external_held.is_empty());
}

#[test]
fn old_track_pedal_release_does_not_cut_the_new_takes_sustain() {
    let mut fixture = local_fixture();
    let node_a = Studio::track_midi_node(1).unwrap();
    fixture
        .studio
        .project
        .tracks
        .push(Track::new(2, "B", TrackKind::Midi));
    let node_b = Studio::track_midi_node(2).unwrap();
    let targets = Arc::clone(&fixture.port_a.targets);
    targets.lock().unwrap()[1] = (node_a, 1);
    let base = live_clock_ns();
    let p_down = fixture.port_a.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
        base,
    );
    assert!(p_down.delivered);
    fixture.studio.apply_routed_midi(p_down);
    let mut take = MidiTake::new(2, 0, 48_000, fixture.studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    fixture.studio.midi_take = Some(take);
    fixture.studio.playhead_frame = 0;
    targets.lock().unwrap()[1] = (node_b, 2);
    let q_down = fixture.port_b.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
        base + 100_000,
    );
    assert!(q_down.delivered);
    fixture.studio.playhead_frame = 4_800;
    fixture.studio.apply_routed_midi(q_down);
    let p_up = fixture.port_a.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 0,
        },
        base + 200_000,
    );
    assert!(p_up.delivered);
    fixture.studio.playhead_frame = 9_600;
    fixture.studio.apply_routed_midi(p_up);
    fixture.studio.playhead_frame = 14_400;
    fixture.studio.finish_midi_take();
    let ClipKind::Midi(midi) = &fixture.studio.project.tracks[1].clips[0].kind else {
        panic!("expected B take clip")
    };
    let lane = midi
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
        .expect("Q sustain lane");
    assert!(
        !lane.points.is_empty()
            && lane
                .points
                .iter()
                .all(|point| { ControllerTarget::Cc(64).to_raw(point.value) == 127 }),
        "old track P's pedal-up must not enter B's take: {:?}",
        lane.points
    );
}

#[test]
fn armed_copy_gets_restoration_after_destination_selection_changes() {
    let mut fixture = local_fixture();
    fixture
        .studio
        .project
        .tracks
        .push(Track::new(2, "Armed", TrackKind::Midi));
    fixture.studio.project.tracks[1].armed = true;
    fixture.studio.selected_track = Some(1);
    let restore_sender = |fixture: &mut LocalFixture| {
        let sender = fixture._controller.live_midi_sender();
        *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender);
    };
    fixture.studio.sync_live_midi();
    restore_sender(&mut fixture);
    let node_a = Studio::track_midi_node(1).unwrap();
    let node_b = Studio::track_midi_node(2).unwrap();
    let targets = Arc::clone(&fixture.port_a.targets);
    targets.lock().unwrap()[1] = (node_a, 1);
    let base = live_clock_ns();
    assert!(
        fixture
            .port_a
            .route(
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 11,
                    value: 0,
                },
                base,
            )
            .delivered
    );
    fixture.studio.project.tracks[1].armed = false;
    fixture.studio.selected_track = Some(2);
    fixture.studio.sync_live_midi();
    restore_sender(&mut fixture);
    targets.lock().unwrap()[1] = (node_b, 2);
    assert!(
        fixture
            .port_b
            .route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100,
                },
                base + 100_000_000,
            )
            .delivered
    );
    fixture.studio.capture_recent_midi(base + 500_000_000);
    let ClipKind::Midi(midi) = &fixture.studio.project.tracks[1].clips[0].kind else {
        panic!("expected armed copy")
    };
    let lane = midi
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
        .expect("armed copy CC11 lane");
    assert!(
        lane.points
            .iter()
            .any(|point| ControllerTarget::Cc(11).to_raw(point.value) == 127),
        "selection change lost CC11=127 restoration in armed copy: {:?}",
        lane.points
    );
}

#[test]
fn channel_panic_records_rests_for_all_tracked_member_controllers() {
    for (controller, rest) in [(7u8, 100u16), (10, 64), (11, 127)] {
        let mut fixture = local_fixture();
        let base = live_clock_ns();
        let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        fixture.studio.midi_take = Some(take);
        fixture.studio.playhead_frame = 0;
        let routed = fixture.port_a.route(
            MidiInputEvent::ControlChange {
                channel: 1,
                controller,
                value: 0,
            },
            base,
        );
        assert!(routed.delivered);
        fixture.studio.apply_routed_midi(routed);
        fixture.studio.playhead_frame = 4_800;
        let panic = fixture
            .port_a
            .route(MidiInputEvent::AllNotesOff { channel: 1 }, base + 100_000);
        assert!(panic.delivered);
        fixture.studio.apply_routed_midi(panic);
        fixture.studio.playhead_frame = 9_600;
        fixture.studio.finish_midi_take();
        let ClipKind::Midi(midi) = &fixture.studio.project.tracks[0].clips[0].kind else {
            panic!("expected recorded clip")
        };
        let lane = midi
            .controllers
            .iter()
            .find(|lane| {
                lane.target == ControllerTarget::Cc(controller) && lane.midi_channel == Some(1)
            })
            .unwrap_or_else(|| panic!("missing recorded member CC{controller} lane"));
        let reset_tick = fixture.studio.tick_at_frame(4_800);
        assert_eq!(
            ControllerTarget::Cc(controller).to_raw(lane.value_at(reset_tick).unwrap()),
            rest,
            "CC{controller} recorded panic rest: {:?}",
            lane.points
        );
    }
}

#[test]
fn hardware_retry_does_not_silence_a_fresh_note_or_postpone_earlier_deadline() {
    let mut fixture = local_fixture();
    fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
        port: "Out A".into(),
        channel: 2,
        return_input: None,
        return_offset_ms: 0.0,
    });
    test_hardware_begin();
    let base = live_clock_ns();
    let on = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        base,
    );
    assert!(on.delivered);
    fixture.studio.apply_routed_midi(on);
    let _ = test_hardware_take();
    test_hardware_begin();
    test_hardware_fail_port("Out A", true);
    let off = fixture.port_a.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        base + 100_000_000,
    );
    assert!(off.delivered);
    fixture.studio.apply_routed_midi(off);
    assert!(fixture.studio.midi_pending_output_panics.contains("Out A"));
    test_hardware_fail_port("Out A", false);
    let _ = test_hardware_take();
    test_hardware_begin();
    // Output is restored but emergency retry has not run yet.
    let fresh = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        },
        base + 200_000_000,
    );
    assert!(fresh.delivered);
    fixture.studio.apply_routed_midi(fresh);
    let sink = test_hardware_take();
    assert!(
        !sink
            .iter()
            .any(|(_, _, event)| { matches!(event, MidiInputEvent::NoteOn { note: 64, .. }) }),
        "fresh hardware note must wait until recovery completes: {sink:?}"
    );
    test_hardware_begin();
    fixture.studio.midi_output_panic_retry_at = None;
    fixture.studio.midi_retry_output_panics();
    let sink = test_hardware_take();
    assert!(
        sink.iter().any(|(port, _, event)| {
            port == "Out A" && matches!(event, MidiInputEvent::AllNotesOff { .. })
        }),
        "recovery must panic old obligations: {sink:?}"
    );
    assert!(
        !sink
            .iter()
            .any(|(_, _, event)| { matches!(event, MidiInputEvent::NoteOn { note: 64, .. }) }),
        "fresh note must not enter the retry panic snapshot: {sink:?}"
    );
    test_hardware_begin();
    let later = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 65,
            velocity: 100,
        },
        base + 300_000_000,
    );
    assert!(later.delivered);
    fixture.studio.apply_routed_midi(later);
    let sink = test_hardware_take();
    assert!(sink.iter().any(|(port, channel, event)| {
        port == "Out A"
            && *channel == 2
            && *event
                == MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 65,
                    velocity: 100,
                }
    }));

    let mut deadline_studio = Studio::with_sample_rate(48_000);
    deadline_studio.midi_schedule_output_panic("Out A");
    let first = deadline_studio.midi_output_panic_retry_at.unwrap();
    std::thread::sleep(std::time::Duration::from_millis(3));
    deadline_studio.midi_schedule_output_panic("Out B");
    assert_eq!(
        deadline_studio.midi_output_panic_retry_at,
        Some(first),
        "another port's later failure must not postpone the earlier retry"
    );
    deadline_studio.midi_output_panic_retry_at = Some(Instant::now() - Duration::from_millis(1));
    let overdue = deadline_studio.midi_output_panic_retry_at.unwrap();
    deadline_studio.midi_schedule_output_panic("Out C");
    assert_eq!(
        deadline_studio.midi_output_panic_retry_at,
        Some(overdue),
        "an already-overdue retry must remain immediately eligible"
    );
}

#[test]
fn ordinary_transport_stop_and_pause_release_hardware_obligations() {
    for pause in [false, true] {
        let mut fixture = local_fixture();
        fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
            port: "Out A".into(),
            channel: 2,
            return_input: None,
            return_offset_ms: 0.0,
        });
        test_hardware_begin();
        let base = live_clock_ns();
        fixture.studio.playhead_frame = 0;
        assert!(fixture.port_a.route_ordered(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            base,
        ));
        fixture.studio.poll_midi_events();
        let sink = test_hardware_take();
        assert!(sink.iter().any(|(port, channel, event)| {
            port == "Out A"
                && *channel == 2
                && *event
                    == MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 100,
                    }
        }));
        *fixture.studio.midi_live.sender.lock().unwrap() =
            Some(fixture._controller.live_midi_sender());
        assert!(fixture.port_a.route_ordered(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            base + 100_000_000,
        ));
        test_hardware_begin();
        if pause {
            fixture.studio.pause_playback();
        } else {
            fixture.studio.stop_playback();
        }
        let sink = test_hardware_take();
        assert!(
            sink.iter().any(|(port, channel, event)| {
                port == "Out A"
                    && *channel == 2
                    && (*event
                        == MidiInputEvent::NoteOff {
                            channel: 1,
                            note: 60,
                        }
                        || matches!(event, MidiInputEvent::AllNotesOff { .. }))
            }),
            "pause={pause}: queued hardware release obligation was lost: {sink:?}"
        );
        assert!(fixture.studio.midi_external_held.is_empty());
        assert!(fixture.studio.midi_pending_output_panics.is_empty());
    }
}

#[test]
fn recorded_sustain_releases_at_manual_and_recovery_panic_tick() {
    for manual in [false, true] {
        let mut fixture = local_fixture();
        let base = live_clock_ns();
        let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        fixture.studio.midi_take = Some(take);
        fixture.studio.playhead_frame = 0;
        assert!(fixture.port_a.route_ordered(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            base,
        ));
        fixture.studio.poll_midi_events();
        let sender = fixture._controller.live_midi_sender();
        *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender.clone());
        fixture.studio.playhead_frame = 4_800;
        assert!(fixture.port_a.route_ordered(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            base + 50_000_000,
        ));
        fixture.studio.poll_midi_events();
        *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender.clone());
        fixture.studio.playhead_frame = 9_600;
        if manual {
            fixture.studio.midi_release_held_notes();
        } else {
            let mut filled = 0usize;
            while sender.send(TimedLiveMidi {
                time_ns: 0,
                node: 99,
                channel: 0,
                message: daw_engine::live_plugin::LiveMidiMessage::NoteOff(0),
                generation: 0,
                delivery_id: 0,
            }) {
                filled += 1;
                assert!(filled <= daw_engine::LIVE_MIDI_CAPACITY);
            }
            assert!(fixture.port_a.route_ordered(
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
                base + 100_000_000,
            ));
            fixture.studio.poll_midi_events();
        }
        fixture.studio.playhead_frame = 19_200;
        fixture.studio.finish_midi_take();
        let ClipKind::Midi(midi) = &fixture.studio.project.tracks[0].clips[0].kind else {
            panic!("nope")
        };
        let lane = midi
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
            .expect("recorded member sustain lane");
        let sustain_tick = fixture.studio.tick_at_frame(4_800);
        let panic_tick = fixture.studio.tick_at_frame(9_600);
        assert_eq!(
            ControllerTarget::Cc(64).to_raw(lane.value_at(sustain_tick).unwrap()),
            127,
            "manual={manual}: sustain down must be recorded: {:?}",
            lane.points
        );
        assert_eq!(
            ControllerTarget::Cc(64).to_raw(lane.value_at(panic_tick - 1).unwrap()),
            127,
            "manual={manual}: sustain must hold until panic tick: {:?}",
            lane.points
        );
        assert_eq!(
            ControllerTarget::Cc(64).to_raw(lane.value_at(panic_tick).unwrap()),
            0,
            "manual={manual}: recorded pedal must release at panic/recovery tick: {:?}",
            lane.points
        );
    }
}

#[test]
fn rejected_member_restore_publishes_nothing_and_next_owner_restores_explicit_rests() {
    use daw_engine::LIVE_MIDI_CAPACITY;
    let mut fixture = local_fixture();
    let node = Studio::track_midi_node(1).unwrap();
    let shared = fixture.studio.midi_live.clone();
    *shared.sender.lock().unwrap() = Some(fixture._controller.live_midi_sender());
    let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
    for channel in 1..16u8 {
        targets.lock().unwrap()[usize::from(channel)] = (node, 1);
    }
    let mut port_p = LiveMidiRouter::with_port(
        shared.clone(),
        "Port P".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let mut port_q = LiveMidiRouter::with_port(
        shared.clone(),
        "Port Q".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let mut port_r = LiveMidiRouter::with_port(
        shared,
        "Port R".into(),
        targets,
        Arc::new(AtomicBool::new(true)),
    );
    let base = live_clock_ns();
    assert!(
        port_p
            .route(
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 7,
                    value: 0,
                },
                base + 10_000_000,
            )
            .delivered
    );
    assert!(
        port_p
            .route(
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 10,
                    value: 0,
                },
                base + 20_000_000,
            )
            .delivered
    );
    process_local_at(&mut fixture, base + 100_000_000);
    assert!(
        port_q
            .route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100,
                },
                base + 120_000_000,
            )
            .delivered
    );
    process_local_at(&mut fixture, base + 200_000_000);
    let sender = fixture._controller.live_midi_sender();
    for _ in 0..(LIVE_MIDI_CAPACITY - 4) {
        assert!(sender.send(TimedLiveMidi {
            time_ns: base + 250_000_000,
            node: 99,
            channel: 0,
            message: daw_engine::live_plugin::LiveMidiMessage::NoteOff(0),
            generation: 0,
            delivery_id: 0,
        }));
    }
    // P moves to member 2: 3 expression restores, CC7, CC10 and CC11 need
    // six slots, and four are free.
    let rejected = port_p.route(
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 11,
            value: 100,
        },
        base + 260_000_000,
    );
    assert!(
        !rejected.delivered,
        "the whole restoration must be rejected in this setup"
    );
    process_local_at(&mut fixture, base + 400_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    assert!(
        log.iter().all(|&(channel, ..)| channel != 2),
        "no part of the rejected restoration may reach member 2: {log:?}"
    );
    fixture.messages.lock().unwrap().clear();
    assert!(
        port_r
            .route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 64,
                    velocity: 100,
                },
                base + 500_000_000,
            )
            .delivered
    );
    process_local_at(&mut fixture, base + 600_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    let restore = log
        .iter()
        .position(|event| *event == (2, 0xB0, 7, 100))
        .expect("next owner on member 2 must receive CC7=100: {log:?}");
    let note = log
        .iter()
        .position(|event| *event == (2, 0x90, 64, 100))
        .expect("next owner note");
    assert!(restore < note, "{log:?}");
}

fn leave_free_ring_slots(sender: &LiveMidiSender, free: usize) {
    let filler = TimedLiveMidi {
        time_ns: 0,
        node: 99,
        channel: 0,
        message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(8_192),
        generation: 0,
        delivery_id: 0,
    };
    // The tests start with an empty ring.
    for _ in free..daw_engine::LIVE_MIDI_CAPACITY {
        assert!(sender.send(filler));
    }
}

#[test]
fn retrigger_and_restore_need_exactly_their_own_ring_slots() {
    // An unbound member retrigger has 1 release, 3 expression restores,
    // CC7 and the onset; without MPE it is a release and an onset.
    for (mpe, needed) in [(false, 2), (true, 6)] {
        for free in [needed - 1, needed] {
            let mut fixture = local_fixture();
            let shared = fixture.studio.midi_live.clone();
            shared.mpe_recording.store(mpe, Ordering::Release);
            let node = Studio::track_midi_node(1).unwrap();
            let base = live_clock_ns();
            let note = MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            };
            if mpe {
                let volume = MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 7,
                    value: 20,
                };
                assert!(fixture.port_a.route(volume, base).delivered);
            }
            assert!(fixture.port_a.route(note, base).delivered);
            shared
                .member_channels
                .lock()
                .unwrap()
                .invalidate_destination_controllers(node, 1);
            process_local_at(&mut fixture, base);
            process_local_at(&mut fixture, base + 10_666_667);
            fixture.messages.lock().unwrap().clear();
            let _ = shared.take_failed_destinations();
            shared.clear_ordered_routes(None);

            let sender = fixture._controller.live_midi_sender();
            leave_free_ring_slots(&sender, free);
            let fits = free == needed;
            assert_eq!(fixture.port_a.route_len(note), needed, "mpe={mpe}");
            assert!(fixture.port_a.route_ordered(note, base + 11_000_000));
            let notices = shared.take_ordered_notices(16);
            let restores = notices
                .iter()
                .filter(|notice| matches!(notice, OrderedNotice::Restore(_)))
                .count();
            assert_eq!(restores, if fits && mpe { 4 } else { 0 });
            assert!(matches!(
                notices.last(),
                Some(OrderedNotice::Routed(queued)) if queued.routed.delivered == fits
            ));
            assert_eq!(
                shared.take_failed_destinations(),
                if fits { vec![] } else { vec![node] },
                "mpe={mpe}: a lost release must request recovery"
            );
            process_local_at(&mut fixture, base + 21_333_334);
            process_local_at(&mut fixture, base + 32_000_001);
            let log = fixture.messages.lock().unwrap().clone();
            for command in [0x80, 0x90] {
                assert_eq!(
                    log.iter().filter(|event| event.1 == command).count(),
                    usize::from(fits),
                    "mpe={mpe} free={free}: {log:?}"
                );
            }
            assert!(fits || log.is_empty(), "mpe={mpe}: {log:?}");
        }
    }
}

#[test]
fn route_len_matches_every_published_route() {
    for mpe in [false, true] {
        let mut fixture = local_fixture();
        let shared = fixture.studio.midi_live.clone();
        shared.mpe_recording.store(mpe, Ordering::Release);
        let mut time = live_clock_ns();
        let on = |note| MidiInputEvent::NoteOn {
            channel: 1,
            note,
            velocity: 100,
        };
        let control = |controller, value| MidiInputEvent::ControlChange {
            channel: 1,
            controller,
            value,
        };
        for event in [
            on(60),
            on(60),
            on(64),
            MidiInputEvent::PolyPressure {
                channel: 1,
                note: 60,
                value: 9,
            },
            control(7, 20),
            control(74, 90),
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            MidiInputEvent::Sustain {
                channel: 1,
                value: 100,
            },
            control(121, 0),
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            },
            control(10, 5),
            MidiInputEvent::AllNotesOff { channel: 1 },
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 9_000,
            },
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 33,
            },
            control(121, 0),
            MidiInputEvent::AllNotesOff { channel: 1 },
            MidiInputEvent::ProgramChange {
                channel: 1,
                program: 3,
            },
        ] {
            time += 1_000;
            let expected = fixture.port_a.route_len(event);
            let sender = shared.sender.lock().unwrap().clone().unwrap();
            let free = |sender: &LiveMidiSender| {
                (0..=daw_engine::LIVE_MIDI_CAPACITY)
                    .rev()
                    .find(|&len| sender.reserve_group(len).is_some())
                    .unwrap()
            };
            let before = free(&sender);
            let _ = fixture.port_a.route(event, time);
            assert_eq!(before - free(&sender), expected, "mpe={mpe}: {event:?}");
        }
    }
}

#[test]
fn callback_rejects_a_member_retrigger_with_its_restores_as_one_delivery() {
    let mut fixture = local_fixture();
    let node = Studio::track_midi_node(1).unwrap();
    let base = live_clock_ns();
    let note = MidiInputEvent::NoteOn {
        channel: 1,
        note: 60,
        velocity: 100,
    };
    assert!(fixture.port_a.route(note, base).delivered);
    process_local_at(&mut fixture, base);
    process_local_at(&mut fixture, base + 10_666_667);
    // A queued note on this node: failing closed discards it and frees
    // its slot in the middle of the rejected retrigger.
    let other = MidiInputEvent::NoteOn {
        channel: 2,
        note: 67,
        velocity: 100,
    };
    let queued = fixture.port_b.route(other, base + 1_000_000_000);
    assert!(queued.delivered);
    process_local_at(&mut fixture, base + 21_333_334);
    for _ in 0..daw_engine::engine::MAX_PENDING_COMMANDS - 4 {
        fixture
            ._controller
            .schedule(daw_engine::ScheduledCommand {
                at_engine_frame: 1_000_000,
                command: daw_engine::EngineCommand::ResetClipMeters,
            })
            .unwrap();
    }
    process_local_at(&mut fixture, base + 32_000_001);
    fixture.messages.lock().unwrap().clear();
    fixture
        .studio
        .midi_live
        .member_channels
        .lock()
        .unwrap()
        .invalidate_destination_controllers(node, 1);
    let routed = fixture.port_a.route(note, base + 1_000_000_001);
    assert!(routed.delivered, "the live ring has room");
    // Past the one-second mark, where an admitted onset would play.
    for block in 4..110 {
        process_local_at(&mut fixture, base + block * 10_666_667);
    }
    let registry = fixture._controller.live_midi_sender().delivery_rejections();
    assert!(registry.is_rejected(routed.delivery_id));
    assert!(registry.is_rejected(queued.delivery_id));
    let log = fixture.messages.lock().unwrap().clone();
    assert!(
        log.iter().all(|&(_, command, ..)| command != 0x90),
        "a rejected onset must not sound: {log:?}"
    );
}

#[test]
fn rejected_cross_track_retrigger_still_releases_original_hardware_output() {
    let mut fixture = local_fixture();
    let node_a = Studio::track_midi_node(1).unwrap();
    fixture
        .studio
        .project
        .tracks
        .push(Track::new(2, "B", TrackKind::Midi));
    let node_b = Studio::track_midi_node(2).unwrap();
    fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
        port: "Out A".into(),
        channel: 2,
        return_input: None,
        return_offset_ms: 0.0,
    });
    fixture.studio.project.tracks[1].midi_out = Some(MidiOutRoute {
        port: "Out B".into(),
        channel: 5,
        return_input: None,
        return_offset_ms: 0.0,
    });
    test_hardware_begin();
    let targets = Arc::clone(&fixture.port_a.targets);
    for channel in 1..16u8 {
        targets.lock().unwrap()[usize::from(channel)] = (node_a, 1);
    }
    let base = live_clock_ns();
    let first = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        base,
    );
    assert!(first.delivered);
    fixture.studio.apply_routed_midi(first);
    let _ = test_hardware_take();
    test_hardware_begin();
    for channel in 1..16u8 {
        targets.lock().unwrap()[usize::from(channel)] = (node_b, 2);
    }
    for channel in 1..16u8 {
        let reserve = fixture.port_b.route(
            MidiInputEvent::NoteOn {
                channel,
                note: 70 + channel,
                velocity: 90,
            },
            base + 100_000_000,
        );
        assert!(reserve.delivered, "reserve member channel {channel}");
    }
    targets.lock().unwrap()[1] = (node_b, 2);
    let rejected = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        base + 200_000_000,
    );
    assert!(!rejected.delivered);
    assert_eq!(rejected.node, None);
    fixture.studio.apply_routed_midi(rejected);
    let sink = test_hardware_take();
    assert!(
        sink.iter().any(|(port, channel, event)| {
            port == "Out A"
                && *channel == 2
                && *event
                    == MidiInputEvent::NoteOff {
                        channel: 1,
                        note: 60,
                    }
        }),
        "rejected replacement must still release the old hardware voice: {sink:?}"
    );
    assert!(sink.iter().all(|(port, _, event)| {
        !(port == "Out B" && matches!(event, MidiInputEvent::NoteOn { .. }))
    }));
    assert!(fixture.studio.midi_external_held.is_empty());
}

#[test]
fn retrospective_sustain_is_isolated_from_another_ports_release() {
    let mut fixture = local_fixture();
    fixture
        .studio
        .project
        .tracks
        .push(Track::new(2, "B", TrackKind::Midi));
    let node_a = Studio::track_midi_node(1).unwrap();
    let node_b = Studio::track_midi_node(2).unwrap();
    let shared = fixture.studio.midi_live.clone();
    let targets_a = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
    let targets_b = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
    for channel in 1..16u8 {
        targets_a.lock().unwrap()[usize::from(channel)] = (node_a, 1);
        targets_b.lock().unwrap()[usize::from(channel)] = (node_b, 2);
    }
    let mut port_p = LiveMidiRouter::with_port(
        shared.clone(),
        "Port P".into(),
        targets_a,
        Arc::new(AtomicBool::new(true)),
    );
    let mut port_q = LiveMidiRouter::with_port(
        shared,
        "Port Q".into(),
        targets_b,
        Arc::new(AtomicBool::new(true)),
    );
    let base = live_clock_ns();
    fixture.studio.selected_track = Some(1);
    fixture.studio.sync_live_midi();
    *fixture.studio.midi_live.sender.lock().unwrap() = Some(fixture._controller.live_midi_sender());
    assert!(
        port_p
            .route(
                MidiInputEvent::Sustain {
                    channel: 1,
                    value: 127,
                },
                base,
            )
            .delivered
    );
    fixture.studio.selected_track = Some(2);
    fixture.studio.sync_live_midi();
    *fixture.studio.midi_live.sender.lock().unwrap() = Some(fixture._controller.live_midi_sender());
    assert!(
        port_q
            .route(
                MidiInputEvent::Sustain {
                    channel: 1,
                    value: 127,
                },
                base + 100_000_000,
            )
            .delivered
    );
    assert!(
        port_p
            .route(
                MidiInputEvent::Sustain {
                    channel: 1,
                    value: 0,
                },
                base + 200_000_000,
            )
            .delivered
    );
    fixture.studio.capture_recent_midi(base + 400_000_000);
    let ClipKind::Midi(midi) = &fixture.studio.project.tracks[1].clips[0].kind else {
        panic!("expected captured B clip")
    };
    let lane = midi
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
        .expect("B sustain lane");
    assert!(
        lane.points
            .iter()
            .all(|point| ControllerTarget::Cc(64).to_raw(point.value) >= 64),
        "P's release contaminated B's sustain lane: {:?}",
        lane.points
    );
}

#[test]
fn armed_copy_change_forces_retained_binding_restoration() {
    let mut fixture = local_fixture();
    fixture
        .studio
        .project
        .tracks
        .push(Track::new(2, "B", TrackKind::Midi));
    let node_a = Studio::track_midi_node(1).unwrap();
    let node_b = Studio::track_midi_node(2).unwrap();
    let shared = fixture.studio.midi_live.clone();
    let targets_a = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
    let targets_b = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
    for channel in 1..16u8 {
        targets_a.lock().unwrap()[usize::from(channel)] = (node_a, 1);
        targets_b.lock().unwrap()[usize::from(channel)] = (node_b, 2);
    }
    let mut port_p = LiveMidiRouter::with_port(
        shared.clone(),
        "Port P".into(),
        targets_a,
        Arc::new(AtomicBool::new(true)),
    );
    let mut port_q = LiveMidiRouter::with_port(
        shared,
        "Port Q".into(),
        targets_b,
        Arc::new(AtomicBool::new(true)),
    );
    let base = live_clock_ns();
    fixture.studio.selected_track = Some(2);
    fixture.studio.sync_live_midi();
    *fixture.studio.midi_live.sender.lock().unwrap() = Some(fixture._controller.live_midi_sender());
    assert!(
        port_q
            .route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 90,
                },
                base,
            )
            .delivered
    );
    assert!(
        port_q
            .route(
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
                base + 10_000_000,
            )
            .delivered
    );
    fixture.studio.project.tracks[1].armed = true;
    fixture.studio.selected_track = Some(1);
    fixture.studio.sync_live_midi();
    *fixture.studio.midi_live.sender.lock().unwrap() = Some(fixture._controller.live_midi_sender());
    assert!(
        port_p
            .route(
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 11,
                    value: 0,
                },
                base + 100_000_000,
            )
            .delivered
    );
    fixture.studio.project.tracks[1].armed = false;
    fixture.studio.selected_track = Some(2);
    fixture.studio.sync_live_midi();
    *fixture.studio.midi_live.sender.lock().unwrap() = Some(fixture._controller.live_midi_sender());
    assert!(
        port_q
            .route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 64,
                    velocity: 100,
                },
                base + 200_000_000,
            )
            .delivered
    );
    fixture.studio.capture_recent_midi(base + 400_000_000);
    let ClipKind::Midi(midi) = &fixture.studio.project.tracks[1].clips[0].kind else {
        panic!("expected armed copy")
    };
    let lane = midi
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
        .expect("armed copy CC11 lane");
    let raws: Vec<u16> = lane
        .points
        .iter()
        .map(|point| ControllerTarget::Cc(11).to_raw(point.value))
        .collect();
    assert!(
        raws.contains(&0) && raws.contains(&127),
        "armed copy must contain mirrored CC11=0 and returning-owner CC11=127: {raws:?}"
    );
    let note = midi.notes.iter().find(|note| note.pitch == 64).unwrap();
    assert_eq!(
        ControllerTarget::Cc(11).to_raw(
            lane.value_at(note.start.ticks())
                .expect("CC11 at returning note")
        ),
        127,
        "returning owner's CC11=127 restoration must precede its note: {raws:?}"
    );
}

#[test]
fn cc121_recording_preserves_cc7_and_cc10_while_panic_resets_them() {
    for panic_control in [false, true] {
        let mut fixture = local_fixture();
        let base = live_clock_ns();
        let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        fixture.studio.midi_take = Some(take);
        let apply = |fixture: &mut LocalFixture, event: MidiInputEvent, time: u64, frame: u64| {
            let routed = fixture.port_a.route(event, time);
            assert!(routed.delivered, "{event:?}");
            fixture.studio.playhead_frame = frame;
            fixture.studio.apply_routed_midi(routed);
        };
        apply(
            &mut fixture,
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            base,
            0,
        );
        apply(
            &mut fixture,
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 7,
                value: 0,
            },
            base + 10_000_000,
            2_400,
        );
        apply(
            &mut fixture,
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 10,
                value: 20,
            },
            base + 20_000_000,
            4_800,
        );
        if panic_control {
            apply(
                &mut fixture,
                MidiInputEvent::AllNotesOff { channel: 1 },
                base + 30_000_000,
                7_200,
            );
        } else {
            apply(
                &mut fixture,
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 121,
                    value: 0,
                },
                base + 30_000_000,
                7_200,
            );
            apply(
                &mut fixture,
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
                base + 40_000_000,
                9_600,
            );
        }
        process_local_at(&mut fixture, base + 100_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        if !panic_control {
            assert!(!log.contains(&(1, 0xB0, 7, 100)), "{log:?}");
            assert!(!log.contains(&(1, 0xB0, 10, 64)), "{log:?}");
        }
        fixture.studio.playhead_frame = 12_000;
        fixture.studio.finish_midi_take();
        let ClipKind::Midi(midi) = &fixture.studio.project.tracks[0].clips[0].kind else {
            panic!("expected recorded clip")
        };
        let lane_raw = |target: ControllerTarget| {
            midi.controllers
                .iter()
                .find(|lane| lane.target == target && lane.midi_channel == Some(1))
                .and_then(|lane| lane.points.last())
                .map(|point| target.to_raw(point.value))
                .unwrap_or_else(|| panic!("missing recorded {target:?}"))
        };
        if panic_control {
            assert_eq!(lane_raw(ControllerTarget::Cc(7)), 100);
            assert_eq!(lane_raw(ControllerTarget::Cc(10)), 64);
        } else {
            assert_eq!(lane_raw(ControllerTarget::Cc(7)), 0);
            assert_eq!(lane_raw(ControllerTarget::Cc(10)), 20);
        }
        let mut capture = Studio::with_sample_rate(48_000);
        capture.project = Project::new("CC121 capture", Tempo::from_bpm(120.0).unwrap());
        capture
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        capture.selected_track = Some(1);
        capture.midi_mpe_recording = true;
        capture.next_id = 10;
        capture.sync_live_midi();
        capture.midi_live = fixture.studio.midi_live.clone();
        capture.capture_recent_midi(base + 150_000_000);
        let ClipKind::Midi(captured) = &capture.project.tracks[0].clips[0].kind else {
            panic!("expected retrospective clip")
        };
        let captured_raw = |target: ControllerTarget| {
            captured
                .controllers
                .iter()
                .find(|lane| lane.target == target && lane.midi_channel == Some(1))
                .and_then(|lane| lane.points.last())
                .map(|point| target.to_raw(point.value))
                .unwrap_or_else(|| panic!("missing retrospective {target:?}"))
        };
        if panic_control {
            assert_eq!(captured_raw(ControllerTarget::Cc(7)), 100);
            assert_eq!(captured_raw(ControllerTarget::Cc(10)), 64);
        } else {
            assert_eq!(captured_raw(ControllerTarget::Cc(7)), 0);
            assert_eq!(captured_raw(ControllerTarget::Cc(10)), 20);
        }
    }
}

#[test]
fn callback_pending_rejection_invalidates_history_and_active_take() {
    use daw_engine::EngineCommand;
    use daw_engine::engine::MAX_PENDING_COMMANDS;
    let mut fixture = local_fixture();
    let node = Studio::track_midi_node(1).unwrap();
    let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    fixture.studio.midi_take = Some(take);
    let base = live_clock_ns();
    fixture
        ._controller
        .immediate(EngineCommand::SetMonitoring(true))
        .unwrap();
    // An independently accepted note must survive the rejection rollback.
    // Let it execute before filling the pending store, which the callback
    // drains before the live ring.
    for event in [
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 48,
            velocity: 90,
        },
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 48,
        },
    ] {
        let routed = fixture.port_a.route(event, base + 1_000_000);
        assert!(routed.delivered, "{event:?}");
        fixture.studio.apply_routed_midi(routed);
    }
    assert_eq!(fixture.studio.midi_take.as_ref().unwrap().notes.len(), 1);
    process_local_at(&mut fixture, base + 20_000_000);
    let accepted = fixture.messages.lock().unwrap().clone();
    assert!(
        accepted
            .iter()
            .any(|&(_, cmd, pitch, _)| cmd == 0x90 && pitch == 48)
    );
    assert!(
        accepted
            .iter()
            .any(|&(_, cmd, pitch, _)| cmd == 0x80 && pitch == 48)
    );
    for _ in 0..MAX_PENDING_COMMANDS {
        fixture
            ._controller
            .schedule(daw_engine::ScheduledCommand {
                at_engine_frame: 1_000_000,
                command: EngineCommand::ResetClipMeters,
            })
            .unwrap();
    }
    process_local_at(&mut fixture, base + 40_000_000);
    let routed_time = base + 45_000_000;
    for event in [
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
    ] {
        assert!(fixture.port_a.route_ordered(event, routed_time));
    }
    fixture.studio.playhead_frame = 0;
    fixture.studio.poll_midi_events();
    assert!(
        fixture
            .studio
            .midi_take
            .as_ref()
            .unwrap()
            .notes
            .iter()
            .any(|note| note.pitch == 60),
        "optimistic UI mirror should have completed the rejected pair"
    );
    let before = fixture
        .studio
        .midi_live
        .capture
        .lock()
        .unwrap()
        .history
        .for_node(node, routed_time + 1_000_000);
    assert!(before.iter().any(|event| {
        matches!(
            event.message,
            daw_engine::live_plugin::LiveMidiMessage::NoteOn(60, 100)
        )
    }));
    process_local_at(&mut fixture, base + 65_000_000);
    let after = fixture
        .studio
        .midi_live
        .capture
        .lock()
        .unwrap()
        .history
        .for_node(node, base + 75_000_000);
    assert!(after.iter().any(|event| matches!(
        event.message,
        daw_engine::live_plugin::LiveMidiMessage::NoteOn(48, 90)
    )));
    assert!(
        !after.iter().any(|event| {
            matches!(
                event.message,
                daw_engine::live_plugin::LiveMidiMessage::NoteOn(60, 100)
            )
        }),
        "callback-side rejected note must leave retrospective history: {after:?}"
    );
    fixture.studio.playhead_frame = 4_800;
    fixture.studio.poll_midi_events();
    assert!(
        !fixture
            .studio
            .midi_take
            .as_ref()
            .unwrap()
            .holds_port_note("Port A", 1, 60,),
        "callback-side rejection must roll back active-take mirror"
    );
    assert!(fixture.studio.midi_take.as_ref().unwrap().held.is_empty());
    let (_, clip, _) = fixture.studio.midi_take.take().unwrap().finish(24_000);
    let pitches: Vec<u8> = clip.notes.iter().map(|note| note.pitch).collect();
    assert_eq!(
        pitches,
        vec![48],
        "rollback must keep the independent note and remove only the rejected pair"
    );
}

#[test]
fn no_driver_recovery_retires_engine_obligations_once_and_keeps_fresh_input() {
    let mut fixture = local_fixture();
    let node = Studio::track_midi_node(1).unwrap();
    let base = live_clock_ns();
    let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    fixture.studio.midi_take = Some(take);
    fixture.studio.midi_pending_panics.insert(node);
    fixture.studio.midi_panics_sent.insert(node, 42);
    fixture.studio.midi_pending_barrier = Some(7);
    test_hardware_begin();
    test_hardware_fail_port("Out A", true);
    fixture
        .studio
        .midi_pending_output_panics
        .insert("Out A".into());
    fixture.studio.midi_output_panic_retry_at = Some(Instant::now() + Duration::from_secs(3600));
    fixture.studio.poll_midi_events();
    assert!(fixture.studio.midi_pending_panics.is_empty());
    assert!(fixture.studio.midi_panics_sent.is_empty());
    assert!(fixture.studio.midi_pending_barrier.is_none());
    assert!(
        fixture.studio.midi_pending_output_panics.contains("Out A"),
        "independent output retry must survive engine obligation retirement"
    );
    let panic_count = |fixture: &LocalFixture| {
        fixture
            .studio
            .midi_live
            .capture
            .lock()
            .unwrap()
            .history
            .for_node(node, base + 500_000_000)
            .into_iter()
            .filter(|event| event.message == daw_engine::live_plugin::LiveMidiMessage::Panic)
            .count()
    };
    let first_panics = panic_count(&fixture);
    assert_eq!(first_panics, 1, "one cleanup panic expected");
    *fixture.studio.midi_live.sender.lock().unwrap() = Some(fixture._controller.live_midi_sender());
    assert!(fixture.port_a.route_ordered(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        },
        base + 100_000_000,
    ));
    fixture.studio.playhead_frame = 4_800;
    fixture.studio.poll_midi_events();
    assert!(
        fixture
            .studio
            .midi_take
            .as_ref()
            .unwrap()
            .holds_port_note("Port A", 1, 64,),
        "second poll must retain fresh routed activity"
    );
    assert_eq!(
        panic_count(&fixture),
        first_panics,
        "no-driver cleanup must not add another synthetic panic on later polls"
    );
    test_hardware_fail_port("Out A", false);
    fixture.studio.midi_output_panic_retry_at = None;
    fixture.studio.midi_retry_output_panics();
    assert!(fixture.studio.midi_pending_output_panics.is_empty());
}

#[test]
fn project_replacement_stop_keeps_monitor_quiet_and_retires_hardware_voice() {
    let mut fixture = local_fixture();
    fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
        port: "Out A".into(),
        channel: 2,
        return_input: None,
        return_offset_ms: 0.0,
    });
    TEST_FORCE_MIDI_CONNECTION.with(|forced| forced.set(true));
    test_hardware_begin();
    let base = live_clock_ns();
    let on = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        base,
    );
    assert!(on.delivered);
    fixture.studio.apply_routed_midi(on);
    assert!(!fixture.studio.midi_external_held.is_empty());
    let _ = test_hardware_take();
    test_hardware_begin();
    let compiles = fixture.studio.graph_compiles;
    fixture.studio.stop_playback_inner(false);
    assert_eq!(
        fixture.studio.graph_compiles, compiles,
        "project replacement rebuilt the outgoing monitor"
    );
    let sink = test_hardware_take();
    assert!(
        sink.iter().any(|(port, _, event)| {
            port == "Out A"
                && matches!(
                    event,
                    MidiInputEvent::AllNotesOff { .. } | MidiInputEvent::Sustain { value: 0, .. }
                )
        }),
        "project replacement left an external voice hanging: {sink:?}"
    );
    assert!(fixture.studio.midi_external_held.is_empty());
    assert!(fixture.studio.midi_pending_output_panics.is_empty());
    TEST_FORCE_MIDI_CONNECTION.with(|forced| forced.set(false));
}

#[test]
fn rejected_release_events_still_release_hardware() {
    for kind in ["note_off", "sustain_up", "panic"] {
        check_hardware_release(kind, false, false);
        check_hardware_release(kind, true, false);
        check_hardware_release(kind, true, true);
    }
}

fn route_take_test_event(
    fixture: &mut LocalFixture,
    event: MidiInputEvent,
    time_ns: u64,
    frame: u64,
) -> u64 {
    fixture.studio.playhead_frame = frame;
    let routed = fixture.port_a.route(event, time_ns);
    assert!(routed.delivered, "{event:?} must reach the live ring");
    let id = routed.delivery_id;
    fixture.studio.apply_routed_midi(routed);
    id
}

fn controller_take_fixture() -> LocalFixture {
    let mut fixture = local_fixture();
    fixture.studio.midi_mpe_recording = false;
    fixture.studio.sync_live_midi();
    *fixture.studio.midi_live.sender.lock().unwrap() = Some(fixture._controller.live_midi_sender());
    fixture.studio.midi_take = Some(MidiTake::new(
        1,
        0,
        48_000,
        fixture.studio.project.tempo_map.clone(),
    ));
    fixture
}

fn saturate_next_take_callback(fixture: &mut LocalFixture) {
    for _ in 0..daw_engine::engine::MAX_PENDING_COMMANDS {
        fixture
            ._controller
            .schedule(daw_engine::ScheduledCommand {
                // The fixture renders 512 frames per callback. The first
                // callback has already run, so these commands fill the store
                // during admission and execute at the start of the second.
                at_engine_frame: 512,
                command: daw_engine::EngineCommand::ResetClipMeters,
            })
            .unwrap();
    }
}

fn test_control(value: u8) -> MidiInputEvent {
    MidiInputEvent::ControlChange {
        channel: 1,
        controller: 11,
        value,
    }
}

// Check the next accepted attack before the UI has had a chance to poll
// the callback's rejection queue. The retired port must not leak its
// expression, and a node silence must restore the other member as well.
fn check_next_member_after_rejection(lost_release: bool) {
    let mut fixture = local_fixture();
    let base = live_clock_ns();
    let note = |channel, note| MidiInputEvent::NoteOn {
        channel,
        note,
        velocity: 100,
    };
    let off = |channel, note| MidiInputEvent::NoteOff { channel, note };
    let take = fixture.studio.initial_midi_take(1, 0, None);
    fixture.studio.midi_take = Some(take);
    for event in [
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 13_000,
        },
        MidiInputEvent::ChannelPressure {
            channel: 1,
            value: 80,
        },
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 74,
            value: 111,
        },
        test_control(55),
        note(1, 60),
        if lost_release {
            note(2, 61)
        } else {
            off(1, 60)
        },
    ] {
        route_take_test_event(&mut fixture, event, base, 0);
    }
    process_local_at(&mut fixture, base + 20_000_000);
    saturate_next_take_callback(&mut fixture);
    let dropped = if lost_release {
        fixture.port_a.route(off(2, 61), base + 30_000_000)
    } else {
        fixture.port_b.route(note(1, 62), base + 30_000_000)
    };
    assert!(dropped.delivered);
    let rejected_id = dropped.delivery_id;
    fixture.studio.playhead_frame = 960;
    fixture.studio.apply_routed_midi(dropped);
    process_local_at(&mut fixture, base + 50_000_000);
    fixture.messages.lock().unwrap().clear();
    let (port, expected) = if lost_release {
        (&mut fixture.port_a, (13_000u16, 80, 111, 55))
    } else {
        (&mut fixture.port_b, (8_192u16, 0, 64, 127))
    };
    let accepted = port.route(note(1, 64), base + 60_000_000);
    let owner = Arc::clone(&accepted.port);
    assert!(accepted.delivered);
    let accepted_id = accepted.delivery_id;
    fixture.studio.playhead_frame = 1_440;
    fixture.studio.apply_routed_midi(accepted);
    process_local_at(&mut fixture, base + 80_000_000);
    let registry = fixture._controller.live_midi_sender().delivery_rejections();
    assert!(registry.is_rejected(rejected_id));
    assert!(!registry.is_rejected(accepted_id));
    let log = fixture.messages.lock().unwrap().clone();
    let attack = log
        .iter()
        .position(|event| *event == (1, 0x90, 64, 100))
        .unwrap_or_else(|| panic!("no accepted note: {log:?}"));
    let (pitch, pressure, timbre, cc) = expected;
    for event in [
        (1, 0xE0, (pitch & 127) as u8, (pitch >> 7) as u8),
        (1, 0xD0, pressure, 0),
        (1, 0xB0, 74, timbre),
        (1, 0xB0, 11, cc),
    ] {
        assert!(
            log[..attack].contains(&event),
            "missing {event:?} before attack: {log:?}"
        );
    }
    fixture.studio.rollback_rejected_deliveries();
    let _ = fixture.studio.midi_take.take().unwrap().finish(2400);
    let next = fixture.studio.initial_midi_take(1, 2400, None);
    assert_eq!(
        next.port_states
            .get(&(1, owner))
            .copied()
            .unwrap_or((8192, 0, 64)),
        (pitch, pressure, timbre)
    );
}

#[test]
fn rejected_member_restore_is_replayed_before_next_accepted_note() {
    check_next_member_after_rejection(false);
}

#[test]
fn rejected_release_restores_other_member_before_next_accepted_note() {
    check_next_member_after_rejection(true);
}

#[test]
fn rejected_member_edits_cannot_return_on_rebind_or_handover() {
    for handover in [false, true] {
        let mut fixture = local_fixture();
        let base = live_clock_ns();
        let pitch = |value| MidiInputEvent::PitchBend { channel: 1, value };
        let pressure = |value| MidiInputEvent::ChannelPressure { channel: 1, value };
        let timbre = |value| MidiInputEvent::ControlChange {
            channel: 1,
            controller: 74,
            value,
        };
        for event in [pitch(9000), pressure(35), timbre(68), test_control(47)] {
            route_take_test_event(&mut fixture, event, base, 0);
        }
        process_local_at(&mut fixture, base + 20_000_000);
        saturate_next_take_callback(&mut fixture);
        let mut drops = Vec::new();
        for event in [
            pitch(12000),
            pitch(11000),
            pressure(96),
            timbre(72),
            test_control(127),
        ] {
            drops.push(route_take_test_event(
                &mut fixture,
                event,
                base + 30_000_000,
                0,
            ));
        }
        process_local_at(&mut fixture, base + 50_000_000);
        let registry = fixture._controller.live_midi_sender().delivery_rejections();
        assert!(drops.iter().all(|id| registry.is_rejected(*id)));
        if handover {
            fixture.studio.midi_reset_routing_preserving_expression();
        } else {
            // A competing input temporarily owns the same member.
            let routed = fixture.port_b.route(pitch(8100), base + 60_000_000);
            assert!(routed.delivered);
            process_local_at(&mut fixture, base + 80_000_000);
        }
        fixture.messages.lock().unwrap().clear();
        let on = MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        };
        let id = route_take_test_event(&mut fixture, on, base + 90_000_000, 0);
        process_local_at(&mut fixture, base + 110_000_000);
        assert!(!registry.is_rejected(id));
        let log = fixture.messages.lock().unwrap().clone();
        let attack = log
            .iter()
            .position(|event| *event == (1, 0x90, 60, 100))
            .unwrap_or_else(|| panic!("missing attack {log:?}"));
        for event in [
            (1, 0xe0, 40, 70),
            (1, 0xd0, 35, 0),
            (1, 0xb0, 74, 68),
            (1, 0xb0, 11, 47),
        ] {
            assert!(
                log[..attack].contains(&event),
                "handover={handover}, missing {event:?}: {log:?}"
            );
        }
        let next = fixture.studio.initial_midi_take(1, 0, None);
        assert_eq!(
            next.port_states.get(&(1, Arc::from("Port A"))),
            Some(&(9000, 35, 68))
        );
    }
}

#[test]
fn full_member_journal_refuses_untrackable_edits_and_resumes_after_settlement() {
    let mut fixture = local_fixture();
    let base = live_clock_ns();
    let pitch = |value| MidiInputEvent::PitchBend { channel: 1, value };
    let on = |note| MidiInputEvent::NoteOn {
        channel: 1,
        note,
        velocity: 100,
    };
    for event in [pitch(9000), test_control(47), on(60)] {
        route_take_test_event(&mut fixture, event, base, 0);
    }
    let node = Studio::track_midi_node(1).unwrap();
    let shared = fixture.studio.midi_live.clone();
    // Pin the oldest receipt and fill the remaining journal slots without
    // also filling the much smaller live ring. A future event can hold
    // the settled prefix back across many callbacks.
    {
        let mut book = shared.member_channels.lock().unwrap();
        let status = book.pending.front().unwrap().status.clone();
        assert!(status.in_flight());
        book.pending
            .resize_with(TAKE_EDIT_LIMIT, || MemberDelivery {
                status: status.clone(),
                restored_member: None,
                releases: Vec::new(),
                member_edit: None,
            });
    }
    for event in [pitch(12000), test_control(88)] {
        let routed = fixture.port_a.route(event, base);
        assert!(!routed.delivered, "untracked edit {event:?}");
        assert!(shared.take_failed_destinations().is_empty());
    }
    assert_eq!(fixture.port_a.member_state(node, 1).pitch, 9000);
    assert_eq!(
        shared.member_port_controllers.lock().unwrap()[&(node, Arc::from("Port A"), 1)][&11],
        47
    );
    assert!(!fixture.port_b.route(on(62), base).delivered);
    assert!(shared.take_failed_destinations().is_empty());
    let off = MidiInputEvent::NoteOff {
        channel: 1,
        note: 60,
    };
    assert!(!fixture.port_a.route(off, base).delivered);
    assert_eq!(shared.take_failed_destinations(), vec![node]);
    process_local_at(&mut fixture, base + 20_000_000);
    assert!(
        fixture
            .port_a
            .route(pitch(9500), base + 30_000_000)
            .delivered
    );
    assert_eq!(fixture.port_a.member_state(node, 1).pitch, 9500);
    assert_eq!(shared.member_channels.lock().unwrap().pending.len(), 1);
}

#[test]
fn full_live_ring_preserves_unrelated_notes_on_lost_expression_but_recovers_releases() {
    for (event, needs_recovery) in [
        (test_control(96), false),
        (
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 9000,
            },
            false,
        ),
        (
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 33,
            },
            false,
        ),
        (
            MidiInputEvent::PolyPressure {
                channel: 1,
                note: 60,
                value: 33,
            },
            false,
        ),
        (
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            true,
        ),
        (
            MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            },
            true,
        ),
        (
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 121,
                value: 0,
            },
            true,
        ),
        (MidiInputEvent::AllNotesOff { channel: 1 }, true),
    ] {
        let mut fixture = controller_take_fixture();
        let base = live_clock_ns();
        let note = MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        };
        route_take_test_event(&mut fixture, note, base, 0);
        process_local_at(&mut fixture, base + 20_000_000);
        leave_free_ring_slots(&fixture._controller.live_midi_sender(), 0);
        let routed = fixture.port_a.route(event, base + 30_000_000);
        assert!(!routed.delivered);
        fixture.studio.apply_routed_midi(routed);
        fixture.studio.midi_collect_failed_destinations();
        let node = Studio::track_midi_node(1).unwrap();
        assert_eq!(
            fixture.studio.midi_pending_panics.contains(&node),
            needs_recovery,
            "{event:?}"
        );
        if !needs_recovery {
            fixture.studio.midi_retry_panics();
            assert!(
                fixture
                    .studio
                    .midi_take
                    .as_ref()
                    .unwrap()
                    .holds_port_note("Port A", 1, 60)
            );
        }
    }
}

#[test]
fn rejected_live_expression_cannot_seed_a_later_take() {
    for event in [
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 12_000,
        },
        MidiInputEvent::ChannelPressure {
            channel: 1,
            value: 63,
        },
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 74,
            value: 100,
        },
    ] {
        let mut fixture = local_fixture();
        let base = live_clock_ns();
        let key = (1, Arc::<str>::from("Port A"));
        let take = fixture.studio.initial_midi_take(1, 0, None);
        fixture.studio.midi_take = Some(take);
        let accepted = MidiInputEvent::PitchBend {
            channel: 1,
            value: 9_000,
        };
        let first = route_take_test_event(&mut fixture, accepted, base, 0);
        process_local_at(&mut fixture, base + 20_000_000);
        saturate_next_take_callback(&mut fixture);
        let lost = route_take_test_event(&mut fixture, event, base + 30_000_000, 960);
        process_local_at(&mut fixture, base + 50_000_000);
        let registry = fixture._controller.live_midi_sender().delivery_rejections();
        assert!(!registry.is_rejected(first));
        assert!(registry.is_rejected(lost), "{event:?}");
        let later = MidiInputEvent::ChannelPressure {
            channel: 1,
            value: 42,
        };
        let last = route_take_test_event(&mut fixture, later, base + 60_000_000, 1_440);
        process_local_at(&mut fixture, base + 80_000_000);
        assert!(!registry.is_rejected(last));
        // No UI poll between the rejection and the next take.
        let _ = fixture.studio.midi_take.take().unwrap().finish(2_400);
        let next = fixture.studio.initial_midi_take(1, 2_400, None);
        assert_eq!(
            next.port_states.get(&key),
            Some(&(9_000, 42, 64)),
            "{event:?}"
        );
        assert_eq!(fixture.studio.midi_mpe_pitch[1], 9_000);
        assert_eq!(fixture.studio.midi_mpe_pressure[1], 42);
        assert_eq!(fixture.studio.midi_mpe_timbre[1], 64);
    }
}

#[test]
fn rejected_retrigger_closes_the_old_node_at_rejection_in_both_ui_orders() {
    for cross_track in [false, true] {
        for callback_first in [false, true] {
            let mut fixture = controller_take_fixture();
            let base = live_clock_ns();
            let note = |note| MidiInputEvent::NoteOn {
                channel: 1,
                note,
                velocity: 100,
            };
            route_take_test_event(&mut fixture, note(60), base, 0);
            route_take_test_event(&mut fixture, note(64), base + 1_000_000, 0);
            process_local_at(&mut fixture, base + 20_000_000);
            assert_eq!(fixture.studio.midi_take.as_ref().unwrap().held.len(), 2);
            if cross_track {
                fixture
                    .studio
                    .project
                    .tracks
                    .push(Track::new(2, "B", TrackKind::Midi));
                fixture.port_a.targets.lock().unwrap()[1] =
                    (Studio::track_midi_node(2).unwrap(), 2);
            }
            saturate_next_take_callback(&mut fixture);
            fixture.studio.playhead_frame = 4_800;
            let routed = fixture.port_a.route(note(60), base + 30_000_000);
            assert!(routed.delivered);
            assert_eq!(
                routed.node,
                Studio::track_midi_node(if cross_track { 2 } else { 1 }).ok()
            );
            let id = routed.delivery_id;
            if callback_first {
                process_local_at(&mut fixture, base + 50_000_000);
                fixture.studio.apply_routed_midi(routed);
            } else {
                fixture.studio.apply_routed_midi(routed);
                process_local_at(&mut fixture, base + 50_000_000);
            }
            assert!(
                fixture
                    ._controller
                    .live_midi_sender()
                    .delivery_rejections()
                    .is_rejected(id)
            );
            fixture.studio.rollback_rejected_deliveries();
            let take = fixture.studio.midi_take.take().unwrap();
            assert!(
                take.held.is_empty(),
                "old node still held, cross={cross_track}, callback first={callback_first}"
            );
            let end_tick = take.ticks_at(4_800);
            let (_, clip, _) = take.finish(480_000);
            assert_eq!(clip.notes.len(), 2);
            for note in clip.notes {
                assert_eq!(note.duration.ticks(), end_tick);
            }
        }
    }
}

#[test]
fn rejected_single_release_closes_the_take_before_or_after_ui_mirror() {
    for pedal in [false, true] {
        for callback_first in [false, true] {
            let mut fixture = controller_take_fixture();
            let base = live_clock_ns();
            let (start, end) = if pedal {
                (
                    MidiInputEvent::Sustain {
                        channel: 1,
                        value: 127,
                    },
                    MidiInputEvent::Sustain {
                        channel: 1,
                        value: 0,
                    },
                )
            } else {
                (
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 100,
                    },
                    MidiInputEvent::NoteOff {
                        channel: 1,
                        note: 60,
                    },
                )
            };
            route_take_test_event(&mut fixture, start, base, 0);
            process_local_at(&mut fixture, base + 20_000_000);
            saturate_next_take_callback(&mut fixture);
            fixture.studio.playhead_frame = 4_800;
            let routed = fixture.port_a.route(end, base + 30_000_000);
            assert!(routed.delivered);
            let id = routed.delivery_id;
            if callback_first {
                process_local_at(&mut fixture, base + 50_000_000);
                fixture.studio.apply_routed_midi(routed);
            } else {
                fixture.studio.apply_routed_midi(routed);
                process_local_at(&mut fixture, base + 50_000_000);
            }
            assert!(
                fixture
                    ._controller
                    .live_midi_sender()
                    .delivery_rejections()
                    .is_rejected(id)
            );
            fixture.studio.rollback_rejected_deliveries();
            let take = fixture.studio.midi_take.take().unwrap();
            let end_tick = take.ticks_at(4_800);
            assert!(take.held.is_empty(), "callback first: {callback_first}");
            let (_, clip, _) = take.finish(480_000);
            if pedal {
                let target = ControllerTarget::Cc(64);
                let lane = &clip.controllers[0];
                assert_eq!(target.to_raw(lane.points.last().unwrap().value), 0);
                assert_eq!(lane.points.last().unwrap().time.ticks(), end_tick);
            } else {
                assert_eq!(clip.notes.len(), 1);
                assert_eq!(clip.notes[0].duration.ticks(), end_tick);
            }
        }
    }
}

#[test]
fn rejected_expression_does_not_schedule_a_panic_for_other_notes() {
    for event in [
        test_control(96),
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 10_000,
        },
        MidiInputEvent::ChannelPressure {
            channel: 1,
            value: 96,
        },
    ] {
        let mut fixture = controller_take_fixture();
        let base = live_clock_ns();
        let note = MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        };
        let on = route_take_test_event(&mut fixture, note, base, 0);
        process_local_at(&mut fixture, base + 20_000_000);
        let rejections = fixture._controller.live_midi_sender().delivery_rejections();
        assert!(!rejections.is_rejected(on));
        assert!(
            fixture
                .studio
                .midi_take
                .as_ref()
                .unwrap()
                .holds_port_note("Port A", 1, 60)
        );
        let other = (Arc::from("Port B"), 2, 67);
        fixture.studio.midi_held.insert(other.clone(), 42);
        fixture
            .studio
            .midi_external_held
            .insert(other.clone(), ("Out B".into(), 5));
        saturate_next_take_callback(&mut fixture);
        // Defer the UI mirror until the callback has rejected the controller.
        let routed = fixture.port_a.route(event, base + 30_000_000);
        assert!(routed.delivered);
        process_local_at(&mut fixture, base + 50_000_000);
        assert!(rejections.is_rejected(routed.delivery_id), "{event:?}");
        fixture.studio.apply_routed_midi(routed);
        fixture.studio.poll_midi_events();
        fixture.studio.poll_midi_events();
        assert_eq!(fixture.studio.midi_held.get(&other), Some(&42));
        assert!(fixture.studio.midi_external_held.contains_key(&other));
        assert!(
            fixture.studio.midi_pending_panics.is_empty(),
            "{event:?} would cut held notes"
        );
        assert!(
            fixture
                .studio
                .midi_take
                .as_ref()
                .unwrap()
                .holds_port_note("Port A", 1, 60)
        );
    }
}

#[test]
fn take_rejection_preserves_later_accepted_controller_and_pitch_bend() {
    let mut outcomes = Vec::new();
    for bend in [false, true] {
        let (target, values) = if bend {
            (ControllerTarget::PitchBend, [7_000, 10_000, 13_000])
        } else {
            (ControllerTarget::Cc(11), [32, 64, 96])
        };
        let event = |value| {
            if bend {
                MidiInputEvent::PitchBend { channel: 1, value }
            } else {
                test_control(value as u8)
            }
        };
        for saturated in [false, true] {
            let mut fixture = controller_take_fixture();
            let base = live_clock_ns();
            let rejections = fixture._controller.live_midi_sender().delivery_rejections();
            let before = route_take_test_event(&mut fixture, event(values[0]), base, 480);
            process_local_at(&mut fixture, base + 20_000_000);
            if saturated {
                saturate_next_take_callback(&mut fixture);
            }
            let middle =
                route_take_test_event(&mut fixture, event(values[1]), base + 30_000_000, 960);
            process_local_at(&mut fixture, base + 50_000_000);
            let later =
                route_take_test_event(&mut fixture, event(values[2]), base + 60_000_000, 1_440);
            process_local_at(&mut fixture, base + 80_000_000);
            assert!(!rejections.is_rejected(before));
            assert_eq!(rejections.is_rejected(middle), saturated);
            assert!(!rejections.is_rejected(later));
            fixture.studio.rollback_rejected_deliveries();
            let take = fixture.studio.midi_take.as_ref().unwrap();
            let recorded: Vec<_> = take.controllers[&target]
                .points
                .iter()
                .map(|point| target.to_raw(point.value))
                .collect();
            let expected = if saturated {
                vec![values[0], values[2]]
            } else {
                values.to_vec()
            };
            outcomes.push((target, saturated, recorded, expected));
        }
    }
    let failures: Vec<_> = outcomes
        .into_iter()
        .filter(|(_, _, recorded, expected)| recorded != expected)
        .collect();
    assert!(
        failures.is_empty(),
        "wrong lane values (target, saturated, actual, expected): {failures:?}"
    );
}

fn last_cc11(studio: &Studio) -> Option<u16> {
    let ClipKind::Midi(clip) = &studio.project.tracks[0].clips[0].kind else {
        panic!("expected recorded controller clip");
    };
    let target = ControllerTarget::Cc(11);
    let lane = clip.controllers.iter().find(|lane| lane.target == target)?;
    lane.points.last().map(|point| target.to_raw(point.value))
}

#[test]
fn stop_waits_for_a_callback_that_decides_after_finalization_begins() {
    for saturated in [false, true] {
        let mut fixture = controller_take_fixture();
        fixture.studio.buffer_frames = 2_048;
        let base = live_clock_ns();
        route_take_test_event(&mut fixture, test_control(32), base, 480);
        process_local_at(&mut fixture, base + 20_000_000);
        if saturated {
            saturate_next_take_callback(&mut fixture);
        }
        let id = route_take_test_event(&mut fixture, test_control(64), base + 30_000_000, 960);
        let registry = fixture._controller.live_midi_sender().delivery_rejections();
        assert_eq!(registry.track_take(id).outcome(), None);
        fixture.studio.playhead_frame = 4_800;

        let engine = &mut fixture.engine;
        let studio = &mut fixture.studio;
        let (stopping, stop) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                stop.recv().unwrap();
                std::thread::sleep(Duration::from_millis(5));
                let mut out = [0.0_f32; 1024];
                engine.process_interleaved_at(&mut out, 2, base + 50_000_000);
            });
            stopping.send(()).unwrap();
            studio.finish_midi_take();
        });

        assert_eq!(registry.is_rejected(id), saturated);
        assert_eq!(
            last_cc11(&fixture.studio),
            Some(if saturated { 32 } else { 64 })
        );
    }
}

#[test]
fn stop_without_a_render_engine_keeps_input_and_does_not_wait() {
    let mut fixture = controller_take_fixture();
    route_take_test_event(&mut fixture, test_control(64), live_clock_ns(), 480);
    drop(fixture.engine);
    assert!(fixture.studio.settle_take_deliveries());
    fixture.studio.finish_midi_take();
    assert_eq!(last_cc11(&fixture.studio), Some(64));
}

#[test]
fn stop_with_a_stalled_callback_is_bounded_and_reports_kept_input() {
    let mut fixture = controller_take_fixture();
    route_take_test_event(&mut fixture, test_control(64), live_clock_ns(), 480);
    fixture.studio.finish_midi_take();
    assert_eq!(last_cc11(&fixture.studio), Some(64));
    assert!(
        fixture
            .studio
            .error
            .as_deref()
            .is_some_and(|e| e.contains("did not confirm"))
    );
}

#[test]
fn take_finalization_consumes_rejection_before_next_ui_poll() {
    for saturated in [false, true] {
        let mut fixture = controller_take_fixture();
        let base = live_clock_ns();
        route_take_test_event(&mut fixture, test_control(32), base, 480);
        process_local_at(&mut fixture, base + 20_000_000);
        if saturated {
            saturate_next_take_callback(&mut fixture);
        }
        let id = route_take_test_event(&mut fixture, test_control(64), base + 30_000_000, 960);
        process_local_at(&mut fixture, base + 50_000_000);
        assert_eq!(
            fixture
                ._controller
                .live_midi_sender()
                .delivery_rejections()
                .is_rejected(id),
            saturated
        );
        fixture.studio.playhead_frame = 4_800;
        fixture.studio.finish_midi_take();
        let ClipKind::Midi(clip) = &fixture.studio.project.tracks[0].clips[0].kind else {
            panic!("expected recorded controller clip");
        };
        let target = ControllerTarget::Cc(11);
        let lane = clip
            .controllers
            .iter()
            .find(|lane| lane.target == target)
            .unwrap();
        assert_eq!(
            lane.points.last().map(|point| target.to_raw(point.value)),
            Some(if saturated { 32 } else { 64 })
        );
    }
}

#[test]
fn take_journal_churn_does_not_forget_a_queued_rejection() {
    let mut fixture = controller_take_fixture();
    let base = live_clock_ns();
    process_local_at(&mut fixture, base);
    saturate_next_take_callback(&mut fixture);
    let rejected = route_take_test_event(&mut fixture, test_control(127), base + 1_000_000, 480);
    process_local_at(&mut fixture, base + 20_000_000);
    let rejections = fixture._controller.live_midi_sender().delivery_rejections();
    assert!(rejections.is_rejected(rejected));
    for batch in 0..10_u64 {
        let time = base + (batch + 3) * 20_000_000;
        for index in 0..64 {
            let event = MidiInputEvent::ControlChange {
                channel: 1,
                controller: 7,
                value: (32 + index) as u8,
            };
            let id = route_take_test_event(
                &mut fixture,
                event,
                time - 1_000_000,
                960 + (batch * 64 + index) * 48,
            );
            assert!(!rejections.is_rejected(id));
        }
        process_local_at(&mut fixture, time);
    }
    fixture.studio.rollback_rejected_deliveries();
    let take = fixture.studio.midi_take.as_ref().unwrap();
    assert!(take.controllers.contains_key(&ControllerTarget::Cc(7)));
    assert!(
        !take.controllers.contains_key(&ControllerTarget::Cc(11)),
        "an unread callback rejection must survive journal churn"
    );
}

#[test]
fn take_journal_pressure_preserves_an_unresolved_delivery_until_callback() {
    for saturated in [false, true] {
        let mut fixture = controller_take_fixture();
        let base = live_clock_ns();
        process_local_at(&mut fixture, base);
        if saturated {
            saturate_next_take_callback(&mut fixture);
        }
        let id = route_take_test_event(&mut fixture, test_control(127), base + 1_000_000, 480);
        let registry = fixture._controller.live_midi_sender().delivery_rejections();
        let status = registry.track_take(id);
        assert_eq!(status.outcome(), None);
        // Delay the callback beyond the ordinary compaction interval.
        // Untagged edits are independent of the saturated live ring.
        let take = fixture.studio.midi_take.as_mut().unwrap();
        let other = ControllerTarget::Cc(7);
        for _ in 0..(TAKE_EDIT_LIMIT - TAKE_ROUTE_RESERVE) {
            assert!(take.begin_take_delivery(0, None));
            take.controller_tracked(0, other, 93, 960);
        }
        assert!(!take.begin_take_delivery(0, None));
        let journal = take.journal.as_ref().unwrap();
        assert_eq!(journal.edits.front().unwrap().id, id);
        assert!(journal.edits.len() <= TAKE_EDIT_LIMIT);

        process_local_at(&mut fixture, base + 20_000_000);
        assert_eq!(status.outcome(), Some(!saturated));
        let notifications = registry.take_newly_rejected();
        assert_eq!(notifications.contains(&id), saturated);
        let take = fixture.studio.midi_take.as_mut().unwrap();
        assert!(take.begin_take_delivery(0, None));
        assert!(take.journal.as_ref().unwrap().edits.is_empty());
        assert_eq!(
            take.controllers.contains_key(&ControllerTarget::Cc(11)),
            !saturated
        );
        assert_eq!(other.to_raw(take.controllers[&other].points[0].value), 93);
    }
}

fn check_hardware_release(kind: &str, saturated: bool, fail_first_send: bool) {
    use daw_engine::engine::MAX_PENDING_COMMANDS;
    let mut fixture = local_fixture();
    fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
        port: "Out A".into(),
        channel: 2,
        return_input: None,
        return_offset_ms: 0.0,
    });
    test_hardware_begin();
    let base = live_clock_ns();
    let setup = if kind == "sustain_up" {
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        }
    } else {
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        }
    };
    route_take_test_event(&mut fixture, setup, base, 0);
    assert!(!fixture.studio.midi_external_held.is_empty(), "{kind}");
    process_local_at(&mut fixture, base + 50_000_000);
    // Change the configured destination without discharging the original
    // destination's obligation first.
    fixture.studio.project.tracks[0]
        .midi_out
        .as_mut()
        .unwrap()
        .port = "Out B".into();
    let occupied = if saturated { MAX_PENDING_COMMANDS } else { 0 };
    for _ in 0..occupied {
        fixture
            ._controller
            .schedule(daw_engine::ScheduledCommand {
                at_engine_frame: 1_000_000,
                command: daw_engine::EngineCommand::ResetClipMeters,
            })
            .unwrap();
    }
    process_local_at(&mut fixture, base + 100_000_000);
    let release = match kind {
        "note_off" => MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        "sustain_up" => MidiInputEvent::Sustain {
            channel: 1,
            value: 0,
        },
        _ => MidiInputEvent::AllNotesOff { channel: 1 },
    };
    let rejections = fixture._controller.live_midi_sender().delivery_rejections();
    assert!(fixture.port_a.route_ordered(release, base + 200_000_000));
    let delivery_id = fixture.port_a.last_stamp.unwrap().sequence + 1;
    process_local_at(&mut fixture, base + 300_000_000);
    assert_eq!(
        rejections.is_rejected(delivery_id),
        saturated,
        "{kind}: unexpected callback delivery outcome"
    );
    test_hardware_fail_port("Out A", fail_first_send);
    fixture.studio.playhead_frame = 4_800;
    fixture.studio.poll_midi_events();
    if fail_first_send {
        assert!(
            fixture.studio.midi_pending_output_panics.contains("Out A"),
            "{kind}"
        );
        assert!(!fixture.studio.midi_external_held.is_empty(), "{kind}");
        test_hardware_fail_port("Out A", false);
        fixture.studio.midi_output_panic_retry_at = None;
        fixture.studio.poll_midi_events();
    }
    let sink = test_hardware_take();
    assert!(
        sink.iter().all(|(port, _, _)| port == "Out A"),
        "{kind}: {sink:?}"
    );
    assert!(
        sink.iter().any(|(_, channel, event)| *channel == 2
            && match kind {
                "note_off" => matches!(event, MidiInputEvent::NoteOff { note: 60, .. }),
                "sustain_up" => matches!(event, MidiInputEvent::Sustain { value: 0, .. }),
                _ => matches!(event, MidiInputEvent::AllNotesOff { .. }),
            }),
        "{kind}: external release was not sent: {sink:?}"
    );
    assert!(fixture.studio.midi_external_held.is_empty(), "{kind}");
    assert!(
        fixture.studio.midi_pending_output_panics.is_empty(),
        "{kind}"
    );
}

#[test]
fn explicit_seek_invalidates_a_retained_restart_origin() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.pending_restart_origin = Some(RestartOrigin::new(
        48_000,
        48_000,
        &studio.project.tempo_map,
    ));
    studio.playhead_frame = 12_345;
    let _ = studio.note_explicit_transport_change();
    assert!(
        studio.pending_restart_origin.is_none(),
        "an explicit seek/Return must take transport ownership from a retained origin"
    );
    studio.switch_sample_rate(96_000);
    assert_eq!(
        studio.playhead_frame, 12_345,
        "a later rate change must not convert the superseded origin over the seek"
    );
}
