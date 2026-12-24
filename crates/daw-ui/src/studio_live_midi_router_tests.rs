// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

type MidiLog = Arc<Mutex<Vec<(u8, u8, u8, u8)>>>;

struct TestTransportGuard {
    previous: bool,
}

impl TestTransportGuard {
    fn enable() -> Self {
        let previous = TEST_TRANSPORT_ENABLED.with(|enabled| enabled.replace(true));
        Self { previous }
    }
}

impl Drop for TestTransportGuard {
    fn drop(&mut self) {
        TEST_TRANSPORT_ENABLED.with(|enabled| enabled.set(self.previous));
    }
}

#[derive(Debug, Default)]
struct MidiRecorder {
    messages: MidiLog,
}

impl daw_engine::instruments::Instrument for MidiRecorder {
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

fn engine_sender() -> LiveMidiSender {
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::midi(2))
        .add_node(NodeSpec::midi(3))
        .add_node(NodeSpec::master(9))
        .route(2, 9, 1.0)
        .route(3, 9, 1.0);
    let (controller, engine) = daw_engine::create_engine(builder.build().unwrap());
    std::mem::forget(engine);
    controller.live_midi_sender()
}

fn table(entries: &[(u8, u32, u64)]) -> PortTargets {
    let mut table = [(NO_MIDI_NODE, 0u64); 16];
    for &(channel, node, track) in entries {
        table[usize::from(channel)] = (node, track);
    }
    Arc::new(Mutex::new(table))
}

fn member_node_table(node: u32) -> PortTargets {
    let mut table = [(NO_MIDI_NODE, 0u64); 16];
    for slot in table.iter_mut().skip(1) {
        *slot = (node, u64::from(node));
    }
    Arc::new(Mutex::new(table))
}

#[test]
fn notes_follow_the_selected_track_and_release_where_they_started() {
    let shared = LiveMidiShared::default();
    let targets = table(&[]);
    let enabled = Arc::new(AtomicBool::new(true));
    let mut router = LiveMidiRouter::with_port(
        shared.clone(),
        "Keys".into(),
        Arc::clone(&targets),
        Arc::clone(&enabled),
    );
    let on = MidiInputEvent::NoteOn {
        channel: 0,
        note: 60,
        velocity: 100,
    };
    let off = MidiInputEvent::NoteOff {
        channel: 0,
        note: 60,
    };
    // No track selected: nothing is routed.
    assert_eq!(router.route(on, 1).node, None);
    // A track but no engine: routed, not delivered, not held.
    targets.lock().unwrap()[0] = (2, 2);
    let routed = router.route(on, 2);
    assert_eq!((routed.node, routed.delivered), (Some(2), false));
    assert_eq!(router.route(off, 3).node, None);
    *shared.sender.lock().unwrap() = Some(engine_sender());
    let routed = router.route(on, 4);
    assert_eq!(
        (
            routed.port.as_ref(),
            routed.node,
            routed.delivered,
            routed.time_ns
        ),
        ("Keys", Some(2), true, 4)
    );
    // Selecting another track keeps the held note's release on node 2.
    targets.lock().unwrap()[0] = (3, 3);
    let routed = router.route(off, 5);
    assert_eq!((routed.node, routed.delivered), (Some(2), true));
    let sustain = MidiInputEvent::Sustain {
        channel: 0,
        value: 127,
    };
    assert_eq!(router.route(sustain, 6).node, Some(3));
    targets.lock().unwrap()[0] = (2, 2);
    let release = MidiInputEvent::Sustain {
        channel: 0,
        value: 0,
    };
    assert_eq!(
        router.route(release, 7).node,
        Some(3),
        "sustain-off follows sustain-on"
    );
    // A UI reset forgets held notes.
    router.route(on, 8);
    shared.reset.fetch_add(1, Ordering::Release);
    assert_eq!(router.route(off, 9).node, None);
    // Disabling Track stops notes while Remote keeps its copy.
    enabled.store(false, Ordering::Release);
    assert_eq!(router.route(on, 10).node, None);
}

#[test]
fn poly_pressure_follows_the_held_key_after_a_track_change() {
    let shared = LiveMidiShared::default();
    *shared.sender.lock().unwrap() = Some(engine_sender());
    let targets = table(&[(1, 21, 21), (2, 22, 22)]);
    let mut router = LiveMidiRouter::with_port(
        shared,
        "keys".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    for channel in [1, 2] {
        let on = decode_midi_message(&[0x90 | channel, 60, 100]).unwrap();
        assert!(router.route(on, 1).delivered);
        targets.lock().unwrap()[usize::from(channel)] = (99, 99);
    }
    for (status, note, owner) in [(0xa1, 60, Some(21)), (0xa2, 60, Some(22)), (0xa1, 61, None)] {
        let event = decode_midi_message(&[status, note, 93]).unwrap();
        let routed = router.route(event, 37);
        assert_eq!(
            (routed.node, routed.delivered, routed.time_ns),
            (owner, owner.is_some(), 37)
        );
    }
}

#[test]
fn channels_and_ports_isolate_their_routes() {
    let shared = LiveMidiShared::default();
    let targets = table(&[(0, 2, 2), (3, 3, 3)]);
    let enabled = Arc::new(AtomicBool::new(true));
    *shared.sender.lock().unwrap() = Some(engine_sender());
    let mut router = LiveMidiRouter::with_port(shared, "Keys".into(), targets, enabled);
    let on = |channel| MidiInputEvent::NoteOn {
        channel,
        note: 64,
        velocity: 90,
    };
    // Channel 0 goes to node 2, channel 3 to node 3; other channels do not.
    assert_eq!(router.route(on(0), 1).node, Some(2));
    assert_eq!(router.route(on(3), 2).node, Some(3));
    assert_eq!(router.route(on(2), 3).node, None);
    assert_eq!(
        router
            .route(
                MidiInputEvent::NoteOff {
                    channel: 0,
                    note: 64
                },
                4
            )
            .node,
        Some(2)
    );
    assert_eq!(
        router
            .route(
                MidiInputEvent::NoteOff {
                    channel: 3,
                    note: 64
                },
                5
            )
            .node,
        Some(3)
    );
    // The port label travels with every message for mapping isolation.
    assert_eq!(router.route(on(0), 6).port.as_ref(), "Keys");
}

#[test]
fn a_reset_generation_clears_every_open_port() {
    let shared = LiveMidiShared::default();
    *shared.sender.lock().unwrap() = Some(engine_sender());
    let enabled = Arc::new(AtomicBool::new(true));
    let mut first = LiveMidiRouter::with_port(
        shared.clone(),
        "First".into(),
        table(&[(0, 2, 2)]),
        Arc::clone(&enabled),
    );
    let mut second = LiveMidiRouter::with_port(
        shared.clone(),
        "Second".into(),
        table(&[(0, 3, 3)]),
        enabled,
    );
    let on = MidiInputEvent::NoteOn {
        channel: 0,
        note: 60,
        velocity: 100,
    };
    let off = MidiInputEvent::NoteOff {
        channel: 0,
        note: 60,
    };
    assert!(first.route(on, 1).delivered);
    assert!(second.route(on, 2).delivered);
    shared.reset.fetch_add(1, Ordering::Release);
    assert_eq!(first.route(off, 3).node, None);
    assert_eq!(second.route(off, 4).node, None);
}

#[test]
fn live_router_same_pitch_and_channel_panic_stay_per_port() {
    let messages = Arc::new(Mutex::new(Vec::new()));
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Live identical ports", Tempo::default());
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
    let mut node_spec = NodeSpec::midi(node);
    node_spec.source = Source::SoundFont {
        instrument: Box::new(MidiRecorder {
            messages: Arc::clone(&messages),
        }),
    };
    builder.add_node(node_spec).add_node(NodeSpec::master(9));
    builder.route(node, 9, 1.0);
    let (controller_engine, mut engine) = daw_engine::create_engine(builder.build().unwrap());
    let shared = studio.midi_live.clone();
    *shared.sender.lock().unwrap() = Some(controller_engine.live_midi_sender());
    let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
    for channel in 1..16 {
        targets.lock().unwrap()[channel] = (node, 1);
    }
    let mut port_a = LiveMidiRouter::with_port(
        shared.clone(),
        "Port A".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let mut port_b = LiveMidiRouter::with_port(
        shared,
        "Port B".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let time = live_clock_ns();
    assert!(
        port_a
            .route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 90
                },
                time,
            )
            .delivered
    );
    assert!(
        port_b
            .route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100
                },
                time,
            )
            .delivered
    );
    let mut block = [0.0_f32; 512];
    engine.process_interleaved_at(&mut block, 2, time + 10_000_000);
    let log = messages.lock().unwrap().clone();
    assert!(
        log.contains(&(1, 0x90, 60, 90)),
        "A voice on channel 1: {log:?}"
    );
    assert!(
        log.contains(&(2, 0x90, 60, 100)),
        "B same-pitch voice on channel 2: {log:?}"
    );
    messages.lock().unwrap().clear();
    assert!(
        port_a
            .route(MidiInputEvent::AllNotesOff { channel: 1 }, time + 1)
            .delivered
    );
    engine.process_interleaved_at(&mut block, 2, time + 20_000_000);
    let panic_log = messages.lock().unwrap().clone();
    assert!(
        panic_log.iter().any(|(channel, command, data1, _)| {
            *channel == 1 && *command == 0xB0 && *data1 == 120
        }),
        "Port A channel panic targets channel 1: {panic_log:?}"
    );
    assert!(
        !panic_log.iter().any(|(channel, _, _, _)| *channel == 2),
        "Port A panic must not touch Port B's same-pitch voice: {panic_log:?}"
    );
    messages.lock().unwrap().clear();
    assert!(
        port_b
            .route(
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60
                },
                time + 2,
            )
            .delivered
    );
    engine.process_interleaved_at(&mut block, 2, time + 30_000_000);
    let release_log = messages.lock().unwrap().clone();
    assert_eq!(
        release_log,
        vec![(2, 0x80, 60, 0)],
        "Port B releases only its own channel-2 voice"
    );
}

#[test]
fn disabled_mpe_preserves_ordinary_cc74_channel_for_raw_midi_destinations() {
    let messages = Arc::new(Mutex::new(Vec::new()));
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("CC74", Tempo::default());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.midi_mpe_recording = false;
    studio.sync_live_midi();
    let node = Studio::track_midi_node(1).unwrap();
    let mut builder = GraphBuilder::new(48_000);
    let mut node_spec = NodeSpec::midi(node);
    node_spec.source = Source::SoundFont {
        instrument: Box::new(MidiRecorder {
            messages: Arc::clone(&messages),
        }),
    };
    builder.add_node(node_spec).add_node(NodeSpec::master(9));
    builder.route(node, 9, 1.0);
    let (controller_engine, mut engine) = daw_engine::create_engine(builder.build().unwrap());
    let shared = studio.midi_live.clone();
    *shared.sender.lock().unwrap() = Some(controller_engine.live_midi_sender());
    let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
    targets.lock().unwrap()[2] = (node, 1);
    let mut router = LiveMidiRouter::with_port(
        shared,
        "Port A".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let time = live_clock_ns();
    assert!(
        router
            .route(
                MidiInputEvent::NoteOn {
                    channel: 2,
                    note: 60,
                    velocity: 100
                },
                time,
            )
            .delivered
    );
    let routed = router.route(
        MidiInputEvent::ControlChange {
            channel: 2,
            controller: 74,
            value: 64,
        },
        time,
    );
    assert!(routed.delivered);
    let mut block = [0.0_f32; 512];
    engine.process_interleaved_at(&mut block, 2, time + 10_000_000);
    let log = messages.lock().unwrap().clone();
    assert!(
        log.iter().any(|(channel, command, data1, data2)| {
            *channel == 2 && *command == 0x90 && *data1 == 60 && *data2 == 100
        }),
        "generic raw-MIDI track receives the note on channel 2: {log:?}"
    );
    assert!(
        log.contains(&(2, 0xB0, 74, 64)),
        "ordinary disabled-MPE CC74 must preserve channel 2: {log:?}"
    );
    assert!(
        !log.contains(&(0, 0xB0, 74, 64)),
        "generic raw-MIDI destination must not be rewritten to channel 0: {log:?}"
    );
}

#[test]
fn live_router_and_recorded_clip_keep_two_ports_independent() {
    use daw_core::model::NoteExpressionKind;
    let messages = Arc::new(Mutex::new(Vec::new()));
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Ports live", Tempo::default());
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
    let mut node_spec = NodeSpec::midi(node);
    node_spec.source = Source::SoundFont {
        instrument: Box::new(MidiRecorder {
            messages: Arc::clone(&messages),
        }),
    };
    builder.add_node(node_spec).add_node(NodeSpec::master(9));
    builder.route(node, 9, 1.0);
    let (controller_engine, mut engine) = daw_engine::create_engine(builder.build().unwrap());
    let shared = studio.midi_live.clone();
    *shared.sender.lock().unwrap() = Some(controller_engine.live_midi_sender());
    let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
    for channel in 1..16 {
        targets.lock().unwrap()[channel] = (node, 1);
    }
    let mut port_a = LiveMidiRouter::with_port(
        shared.clone(),
        "Port A".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let mut port_b = LiveMidiRouter::with_port(
        shared,
        "Port B".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    studio.midi_take = Some(take);
    let time = live_clock_ns();
    studio.playhead_frame = 0;
    let a_on = port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        time,
    );
    assert!(a_on.delivered);
    studio.apply_routed_midi(a_on);
    let b_on = port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        },
        time,
    );
    assert!(b_on.delivered);
    studio.apply_routed_midi(b_on);
    studio.playhead_frame = 12_000;
    let a_bend = port_a.route(
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 13_000,
        },
        time,
    );
    assert!(a_bend.delivered);
    studio.apply_routed_midi(a_bend);
    let b_bend = port_b.route(
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 7_000,
        },
        time,
    );
    assert!(b_bend.delivered);
    studio.apply_routed_midi(b_bend);
    let a_pressure = port_a.route(
        MidiInputEvent::ChannelPressure {
            channel: 1,
            value: 70,
        },
        time,
    );
    assert!(a_pressure.delivered);
    studio.apply_routed_midi(a_pressure);
    let b_timbre = port_b.route(
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 74,
            value: 110,
        },
        time,
    );
    assert!(b_timbre.delivered);
    studio.apply_routed_midi(b_timbre);
    studio.playhead_frame = 24_000;
    let a_off = port_a.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        time,
    );
    assert!(a_off.delivered);
    studio.apply_routed_midi(a_off);
    let b_off = port_b.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 64,
        },
        time,
    );
    assert!(b_off.delivered);
    studio.apply_routed_midi(b_off);
    let mut block = [0.0_f32; 512];
    engine.process_interleaved_at(&mut block, 2, time + 10_000_000);
    let log = messages.lock().unwrap().clone();
    assert!(
        log.contains(&(1, 0x90, 60, 90)),
        "Port A note on channel 1: {log:?}"
    );
    assert!(
        log.contains(&(2, 0x90, 64, 100)),
        "Port B note on distinct channel 2: {log:?}"
    );
    assert!(
        log.iter().any(|(channel, command, data1, data2)| {
            *channel == 1
                && *command == 0xE0
                && (u16::from(*data1) | u16::from(*data2) << 7) == 13_000
        }),
        "Port A bend stays on channel 1: {log:?}"
    );
    assert!(
        log.iter().any(|(channel, command, data1, data2)| {
            *channel == 2
                && *command == 0xE0
                && (u16::from(*data1) | u16::from(*data2) << 7) == 7_000
        }),
        "Port B bend stays on channel 2: {log:?}"
    );
    assert!(
        !log.iter().any(|(channel, command, data1, data2)| {
            *channel == 1
                && *command == 0xE0
                && (u16::from(*data1) | u16::from(*data2) << 7) == 7_000
        }),
        "Port B must not overwrite Port A's response bend: {log:?}"
    );
    assert!(log.contains(&(1, 0x80, 60, 0)));
    assert!(log.contains(&(2, 0x80, 64, 0)));
    assert!(
        !log.contains(&(1, 0x80, 64, 0)),
        "Port B note-off must not release A's same channel"
    );

    let (_, clip, duration) = studio.midi_take.take().unwrap().finish(24_000);
    let a = clip.notes.iter().find(|note| note.pitch == 60).unwrap();
    let b = clip.notes.iter().find(|note| note.pitch == 64).unwrap();
    let ae = a.expression.as_ref().unwrap();
    let be = b.expression.as_ref().unwrap();
    assert_eq!((ae.channel, be.channel), (Some(1), Some(2)));
    let a_pitch: Vec<u16> = ae
        .events(a.duration.ticks())
        .into_iter()
        .filter_map(|(_, kind)| match kind {
            NoteExpressionKind::Pitch(value) => Some(value),
            _ => None,
        })
        .collect();
    let b_pitch: Vec<u16> = be
        .events(b.duration.ticks())
        .into_iter()
        .filter_map(|(_, kind)| match kind {
            NoteExpressionKind::Pitch(value) => Some(value),
            _ => None,
        })
        .collect();
    assert!(
        a_pitch.contains(&13_000) && !a_pitch.contains(&7_000),
        "A recorded pitch {a_pitch:?}"
    );
    assert!(
        b_pitch.contains(&7_000) && !b_pitch.contains(&13_000),
        "B recorded pitch {b_pitch:?}"
    );
    assert_eq!(ae.pressure.last().map(|point| point.value), Some(70));
    assert_eq!(be.timbre.last().map(|point| point.value), Some(110));

    studio.project.tracks[0].clips.push(Clip {
        id: 100,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(duration),
        kind: ClipKind::Midi(clip),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    studio.selected_clip = Some(100);
    let scheduled = studio.compiled_midi_events();
    assert!(
        scheduled.iter().any(|(_, command)| matches!(
            command,
            daw_engine::EngineCommand::LiveMidi {
                channel: 1,
                message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(13_000),
                ..
            }
        )),
        "Arrangement schedules A bend on channel 1"
    );
    assert!(
        scheduled.iter().any(|(_, command)| matches!(
            command,
            daw_engine::EngineCommand::LiveMidi {
                channel: 2,
                message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(7_000),
                ..
            }
        )),
        "Arrangement schedules B bend on channel 2"
    );
    let (bytes, _) = studio.midi_export_bytes(false).unwrap();
    let exported = daw_core::import_midi(&bytes).unwrap();
    let track1 = exported
        .tracks
        .iter()
        .find(|track| track.channel == 1)
        .unwrap();
    let track2 = exported
        .tracks
        .iter()
        .find(|track| track.channel == 2)
        .unwrap();
    let exported_pitches = |track: &daw_core::ImportedMidiTrack| {
        track
            .clip
            .notes
            .iter()
            .filter_map(|note| note.expression.as_ref())
            .flat_map(|expression| expression.pitch.iter().map(|point| point.value))
            .collect::<Vec<_>>()
    };
    assert!(exported_pitches(track1).contains(&13_000));
    assert!(exported_pitches(track2).contains(&7_000));
}

#[test]
fn reopened_syn1_playback_and_offline_render_ignore_mpe_recording_preference() {
    use daw_core::model::{NoteExpression, NoteExpressionPoint};
    let mut source = Studio::with_sample_rate(48_000);
    source.project = Project::new("Saved SYN-1 expression", Tempo::default());
    let native = daw_engine::NativeKind::Poly;
    let mut track = Track::new(1, "SYN-1", TrackKind::Midi);
    track.instrument = Some(daw_core::BuiltinInstrument::native(
        native.bank(),
        native.presets()[0].name,
        native.default_values(),
    ));
    let mut midi = MidiClip::new(vec![
        MidiNote {
            expression: Some(NoteExpression {
                channel: Some(1),
                pitch: vec![NoteExpressionPoint {
                    tick: 0,
                    value: 9_000,
                }],
                pressure: vec![NoteExpressionPoint { tick: 0, value: 30 }],
                timbre: vec![NoteExpressionPoint { tick: 0, value: 20 }],
            }),
            step: Default::default(),
            pitch: 60,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(2 * PPQ),
            velocity: 100,
            muted: false,
        },
        MidiNote {
            expression: Some(NoteExpression {
                channel: Some(2),
                pitch: vec![NoteExpressionPoint {
                    tick: 0,
                    value: 7_000,
                }],
                pressure: vec![NoteExpressionPoint { tick: 0, value: 90 }],
                timbre: vec![NoteExpressionPoint {
                    tick: 0,
                    value: 110,
                }],
            }),
            step: Default::default(),
            pitch: 64,
            start: MusicalTime::from_ticks(PPQ / 4),
            duration: MusicalTime::from_ticks(2 * PPQ),
            velocity: 100,
            muted: false,
        },
    ]);
    midi.midi_channel = Some(1);
    track.clips.push(Clip {
        id: 2,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(4 * PPQ),
        kind: ClipKind::Midi(midi),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    source.project.tracks.push(track);
    source.next_id = 10;
    source.project.prepare_session().unwrap();
    let saved = daw_core::project_to_json(&source.project, false).unwrap();

    let playback = |mpe_recording: bool| -> Vec<f32> {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = daw_core::load_project_bytes(&saved).unwrap().project;
        studio.view = View::Arrangement;
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = mpe_recording;
        let schedule = studio.compiled_arrangement_schedule();
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller
            .immediate(EngineCommand::SetGain {
                node: METRONOME_ID,
                gain: 0.0,
            })
            .unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut out = Vec::new();
        let mut block = vec![0.0_f32; 512 * 2];
        for _ in 0..12 {
            engine.process_interleaved(&mut block, 2);
            out.extend(block.chunks_exact(2).map(|frame| frame[0]));
        }
        out
    };
    let default_pref = playback(false);
    let enabled_pref = playback(true);
    assert!(default_pref.iter().any(|sample| sample.abs() > 0.0001));
    assert_eq!(
        default_pref, enabled_pref,
        "saved SYN-1 clip playback must not depend on the MPE recording preference"
    );

    let dir = std::env::temp_dir().join(format!("rusty-syn1-preference-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let offline = |mpe_recording: bool, name: &str| -> Vec<f32> {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = daw_core::load_project_bytes(&saved).unwrap().project;
        studio.view = View::Arrangement;
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = mpe_recording;
        let schedule = studio.compiled_arrangement_schedule();
        let graph = studio.compiled_graph_with_live(false).unwrap();
        let path = dir.join(name);
        render_mix_to_wav(graph, &schedule, 6_000, &path, 48_000).unwrap();
        let samples = hound::WavReader::open(&path)
            .unwrap()
            .into_samples::<f32>()
            .map(Result::unwrap)
            .collect::<Vec<_>>();
        let _ = std::fs::remove_file(path);
        samples
    };
    let offline_default = offline(false, "default.wav");
    let offline_enabled = offline(true, "enabled.wav");
    let _ = std::fs::remove_dir_all(dir);
    assert!(offline_default.iter().any(|sample| sample.abs() > 0.0001));
    assert_eq!(
        offline_default, offline_enabled,
        "offline SYN-1 render must not depend on the MPE recording preference"
    );
}

#[test]
fn disabled_mpe_syn1_keeps_legacy_cc74_filter_routing_only_for_syn1() {
    let render = |mpe: bool, cc_channel: u8| {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("SYN-1 CC74", Tempo::default());
        let native = daw_engine::NativeKind::Poly;
        let mut track = Track::new(1, "SYN-1", TrackKind::Midi);
        track.instrument = Some(daw_core::BuiltinInstrument::native(
            native.bank(),
            native.presets()[0].name,
            native.default_values(),
        ));
        studio.project.tracks.push(track);
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = mpe;
        let node = Studio::track_midi_node(1).unwrap();
        let graph = studio.compiled_graph_with_live(false).unwrap();
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller.immediate(EngineCommand::Play).unwrap();
        controller
            .immediate(EngineCommand::LiveInputMidi {
                node,
                channel: 2,
                message: LiveMidiMessage::NoteOn(60, 100),
                generation: 0,
            })
            .unwrap();
        controller
            .immediate(EngineCommand::LiveInputMidi {
                node,
                channel: cc_channel,
                message: LiveMidiMessage::ControlChange(74, 127),
                generation: 0,
            })
            .unwrap();
        let mut out = Vec::new();
        for _ in 0..4 {
            let mut block = vec![0.0_f32; 128 * 2];
            engine.process_interleaved(&mut block, 2);
            out.extend(block.chunks_exact(2).map(|frame| frame[0]));
        }
        out
    };
    let legacy_ch2 = render(false, 2);
    let legacy_ch0 = render(false, 0);
    assert!(
        legacy_ch2.iter().any(|sample| sample.abs() > 0.000_001),
        "SYN-1 renders a note"
    );
    assert_eq!(
        legacy_ch2, legacy_ch0,
        "MPE-disabled SYN-1 channel-2 CC74 must match the legacy channel-0 filter path"
    );
    let mpe_ch2 = render(true, 2);
    let mpe_ch0 = render(true, 0);
    assert_ne!(
        mpe_ch2, mpe_ch0,
        "MPE-enabled SYN-1 keeps member-channel CC74 distinct from master cutoff"
    );
}

struct MemberRouterFixture {
    studio: Studio,
    port_a: LiveMidiRouter,
    port_b: LiveMidiRouter,
    messages: MidiLog,
    _controller: daw_engine::Controller,
    engine: daw_engine::RenderEngine,
    _node: u32,
}

fn member_router_fixture() -> MemberRouterFixture {
    let messages = Arc::new(Mutex::new(Vec::new()));
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Member router", Tempo::default());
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
    let mut node_spec = NodeSpec::midi(node);
    node_spec.source = Source::SoundFont {
        instrument: Box::new(MidiRecorder {
            messages: Arc::clone(&messages),
        }),
    };
    builder.add_node(node_spec).add_node(NodeSpec::master(9));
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
    MemberRouterFixture {
        studio,
        port_a,
        port_b,
        messages,
        _controller: controller,
        engine,
        _node: node,
    }
}

fn process_engine(engine: &mut daw_engine::RenderEngine, time_ns: u64) {
    let mut block = [0.0_f32; 512];
    engine.process_interleaved_at(&mut block, 2, time_ns);
}

fn advance_router_time(time: &mut u64) -> u64 {
    *time = time.saturating_add(100_000);
    *time
}

#[test]
fn controller_only_member_traffic_reclaims_ephemeral_channels_and_scopes_by_destination() {
    let shared = LiveMidiShared::default();
    shared.mpe_recording.store(true, Ordering::Release);
    let targets = member_node_table(2);
    let mut port_a = LiveMidiRouter::with_port(
        shared.clone(),
        "Port A".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    // Controller-only traffic with no engine delivery must not consume
    // strong note capacity.
    let time = live_clock_ns();
    for channel in 1..16u8 {
        assert!(
            !port_a
                .route(
                    MidiInputEvent::PitchBend {
                        channel,
                        value: 9_000 + u16::from(channel),
                    },
                    time,
                )
                .delivered
        );
        assert!(
            !port_a
                .route(
                    MidiInputEvent::ControlChange {
                        channel,
                        controller: 74,
                        value: 100,
                    },
                    time,
                )
                .delivered
        );
    }
    *shared.sender.lock().unwrap() = Some(engine_sender());
    let mut port_b = LiveMidiRouter::with_port(
        shared.clone(),
        "Port B".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let note_time = time + 1;
    let routed = port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        note_time,
    );
    assert!(
        routed.delivered,
        "controller-only A must not reject B's first note"
    );
    assert_eq!(routed.node, Some(2));
    assert!(matches!(
        shared.take_note_route(&Arc::from("Port B"), note_time, 1, 60),
        Some(RoutedMemberOutcome::Channel(_))
    ));

    // Per-destination ownership: filling destination 2 with strong groups
    // must not block destination 3 or leak via a route change.
    let node2 = member_node_table(2);
    let node3 = member_node_table(3);
    let shared = LiveMidiShared::default();
    shared.mpe_recording.store(true, Ordering::Release);
    *shared.sender.lock().unwrap() = Some(engine_sender());
    let mut a = LiveMidiRouter::with_port(
        shared.clone(),
        "A".into(),
        Arc::clone(&node2),
        Arc::new(AtomicBool::new(true)),
    );
    for channel in 1..16u8 {
        assert!(
            a.route(
                MidiInputEvent::NoteOn {
                    channel,
                    note: 40 + channel,
                    velocity: 90,
                },
                time,
            )
            .delivered
        );
    }
    let mut other_destination = LiveMidiRouter::with_port(
        shared.clone(),
        "Other".into(),
        Arc::clone(&node3),
        Arc::new(AtomicBool::new(true)),
    );
    assert!(
        other_destination
            .route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 64,
                    velocity: 100,
                },
                time + 2,
            )
            .delivered,
        "capacity must be scoped per destination node"
    );
    let mut changed_route = LiveMidiRouter::with_port(
        shared,
        "Changed".into(),
        node2,
        Arc::new(AtomicBool::new(true)),
    );
    // Switching the table to node 3 gives that destination its own book.
    *changed_route.targets.lock().unwrap() = *node3.lock().unwrap();
    assert!(
        changed_route
            .route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 67,
                    velocity: 100,
                },
                time + 3,
            )
            .delivered
    );
}

#[test]
fn reallocated_member_channel_restores_expression_for_each_owner() {
    use daw_core::model::NoteExpressionKind;
    let mut fixture = member_router_fixture();
    let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    fixture.studio.midi_take = Some(take);
    let mut time = live_clock_ns();
    let next_time = |time: &mut u64| {
        *time = time.saturating_add(100_000);
        *time
    };
    let apply = |studio: &mut Studio, routed: RoutedMidi| studio.apply_routed_midi(routed);
    // Phase 1: Port A plays member 1 with non-neutral expression, then
    // releases the note. The channel becomes free but A's state remains.
    fixture.studio.playhead_frame = 0;
    let routed = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        next_time(&mut time),
    );
    apply(&mut fixture.studio, routed);
    fixture.studio.playhead_frame = 6_000;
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
            value: 110,
        },
    ] {
        let routed = fixture.port_a.route(event, next_time(&mut time));
        assert!(routed.delivered);
        apply(&mut fixture.studio, routed);
    }
    fixture.studio.playhead_frame = 12_000;
    let routed = fixture.port_a.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        next_time(&mut time),
    );
    assert!(routed.delivered);
    apply(&mut fixture.studio, routed);
    process_engine(&mut fixture.engine, time + 1_000_000);
    fixture.messages.lock().unwrap().clear();

    // Phase 2: B plays the same member channel without sending expression.
    // Before NoteOn the worker must receive B's complete neutral state.
    fixture.studio.playhead_frame = 24_000;
    let routed = fixture.port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        },
        next_time(&mut time),
    );
    assert!(routed.delivered);
    apply(&mut fixture.studio, routed);
    fixture.studio.playhead_frame = 30_000;
    let routed = fixture.port_b.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 64,
        },
        next_time(&mut time),
    );
    apply(&mut fixture.studio, routed);
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    let note_at = log
        .iter()
        .position(|&(channel, command, note, velocity)| {
            channel == 1 && command == 0x90 && note == 64 && velocity == 100
        })
        .unwrap_or_else(|| panic!("B note missing: {log:?}"));
    let bend_at = log
        .iter()
        .position(|&(channel, command, d1, d2)| {
            channel == 1 && command == 0xE0 && (u16::from(d1) | (u16::from(d2) << 7)) == 8192
        })
        .unwrap_or_else(|| panic!("B neutral bend restore missing: {log:?}"));
    let pressure_at = log
        .iter()
        .position(|&(channel, command, _, value)| channel == 1 && command == 0xD0 && value == 0)
        .unwrap_or_else(|| panic!("B neutral pressure restore missing: {log:?}"));
    let timbre_at = log
        .iter()
        .position(|&(channel, command, controller, value)| {
            channel == 1 && command == 0xB0 && controller == 74 && value == 64
        })
        .unwrap_or_else(|| panic!("B neutral timbre restore missing: {log:?}"));
    assert!(
        bend_at < note_at && pressure_at < note_at && timbre_at < note_at,
        "{log:?}"
    );
    assert!(
        !log.iter().any(|&(channel, command, d1, d2)| {
            channel == 1 && command == 0xE0 && (u16::from(d1) | (u16::from(d2) << 7)) == 13_000
        }),
        "B inherited A's bend: {log:?}"
    );
    fixture.messages.lock().unwrap().clear();

    // Phase 3: A returns. Its saved bend, pressure and timbre are restored
    // completely before the NoteOn.
    fixture.studio.playhead_frame = 36_000;
    let routed = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        next_time(&mut time),
    );
    assert!(routed.delivered);
    apply(&mut fixture.studio, routed);
    fixture.studio.playhead_frame = 42_000;
    let routed = fixture.port_a.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        next_time(&mut time),
    );
    apply(&mut fixture.studio, routed);
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    let note_at = log
        .iter()
        .position(|&(channel, command, note, velocity)| {
            channel == 1 && command == 0x90 && note == 60 && velocity == 90
        })
        .unwrap_or_else(|| panic!("A return note missing: {log:?}"));
    let bend_at = log
        .iter()
        .position(|&(channel, command, d1, d2)| {
            channel == 1 && command == 0xE0 && (u16::from(d1) | (u16::from(d2) << 7)) == 13_000
        })
        .unwrap_or_else(|| panic!("A pitch restore missing: {log:?}"));
    let pressure_at = log
        .iter()
        .position(|&(channel, command, value, _)| channel == 1 && command == 0xD0 && value == 80)
        .unwrap_or_else(|| panic!("A pressure restore missing: {log:?}"));
    let timbre_at = log
        .iter()
        .position(|&(channel, command, controller, value)| {
            channel == 1 && command == 0xB0 && controller == 74 && value == 110
        })
        .unwrap_or_else(|| panic!("A timbre restore missing: {log:?}"));
    assert!(
        bend_at < note_at && pressure_at < note_at && timbre_at < note_at,
        "{log:?}"
    );

    let (_, clip, _) = fixture.studio.midi_take.take().unwrap().finish(48_000);
    let b = clip
        .notes
        .iter()
        .find(|note| note.pitch == 64)
        .expect("B recorded note");
    let b_expression = b.expression.as_ref().unwrap();
    assert_eq!(b_expression.pitch[0].value, 8192);
    assert_eq!(b_expression.pressure[0].value, 0);
    assert_eq!(b_expression.timbre[0].value, 64);
    let a_return = clip
        .notes
        .iter()
        .filter(|note| note.pitch == 60 && note.velocity == 90)
        .max_by_key(|note| note.start.ticks())
        .expect("A return recorded note");
    let a_expression = a_return.expression.as_ref().unwrap();
    assert_eq!(a_expression.pitch[0].value, 13_000);
    assert_eq!(a_expression.pressure[0].value, 80);
    assert_eq!(a_expression.timbre[0].value, 110);
    let pitch_values: Vec<u16> = a_expression
        .events(a_return.duration.ticks())
        .into_iter()
        .filter_map(|(_, kind)| match kind {
            NoteExpressionKind::Pitch(value) => Some(value),
            _ => None,
        })
        .collect();
    assert!(pitch_values.contains(&13_000));
}

#[test]
fn sustain_retains_member_ownership_and_releases_exact_channel() {
    let mut fixture = member_router_fixture();
    let mut time = live_clock_ns();
    let routed = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    let routed = fixture.port_a.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    let a_channel = log
        .iter()
        .find(|&&(_, command, note, _)| command == 0x90 && note == 60)
        .map(|&(channel, _, _, _)| channel)
        .unwrap_or_else(|| panic!("A note missing: {log:?}"));
    assert!(log.contains(&(a_channel, 0xB0, 64, 127)), "{log:?}");
    fixture.messages.lock().unwrap().clear();

    let routed = fixture.port_a.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    let routed = fixture.port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    assert!(log.contains(&(a_channel, 0x80, 60, 0)), "{log:?}");
    let b_channel = log
        .iter()
        .find(|&&(_, command, note, _)| command == 0x90 && note == 64)
        .map(|&(channel, _, _, _)| channel)
        .unwrap_or_else(|| panic!("B note missing: {log:?}"));
    assert_ne!(
        b_channel, a_channel,
        "A's active sustain must retain its effective channel: {log:?}"
    );
    fixture.messages.lock().unwrap().clear();

    // Pedal-up must use the exact channel that received pedal-down, even
    // though B now owns another member channel.
    let routed = fixture.port_a.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 0,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    assert!(log.contains(&(a_channel, 0xB0, 64, 0)), "{log:?}");
    assert!(!log.contains(&(b_channel, 0xB0, 64, 0)), "{log:?}");
    fixture.messages.lock().unwrap().clear();

    // Release B, then verify ChannelPanic drops A's obligation and lets a
    // new owner take the channel; a late pedal-up cannot touch B.
    let routed = fixture.port_b.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 64,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    let routed = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 67,
            velocity: 90,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    let routed = fixture.port_a.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    let panic_channel = log
        .iter()
        .find(|&&(_, command, note, _)| command == 0x90 && note == 67)
        .map(|&(channel, _, _, _)| channel)
        .unwrap_or_else(|| panic!("A second note missing: {log:?}"));
    fixture.messages.lock().unwrap().clear();
    let routed = fixture.port_a.route(
        MidiInputEvent::AllNotesOff { channel: 1 },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    assert!(
        log.contains(&(panic_channel, 0xB0, 120, 0)),
        "panic must target A's effective channel: {log:?}"
    );
    fixture.messages.lock().unwrap().clear();
    let mut port_c = LiveMidiRouter::with_port(
        fixture.port_a.shared.clone(),
        "Port C".into(),
        Arc::clone(&fixture.port_a.targets),
        Arc::new(AtomicBool::new(true)),
    );
    let routed = port_c.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 70,
            velocity: 100,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    assert!(
        log.iter().any(|&(channel, command, note, _)| {
            channel == a_channel && command == 0x90 && note == 70
        }),
        "panic released A's preferred channel for a fresh owner: {log:?}"
    );
    fixture.messages.lock().unwrap().clear();
    let routed = port_c.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 70,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    let routed = fixture.port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 62,
            velocity: 100,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    let b_reclaimed = log
        .iter()
        .find(|&&(_, command, note, _)| command == 0x90 && note == 62)
        .map(|&(channel, _, _, _)| channel)
        .unwrap_or_else(|| panic!("B reclaimed note missing: {log:?}"));
    fixture.messages.lock().unwrap().clear();
    let routed = fixture.port_a.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 0,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    assert!(
        !log.contains(&(b_reclaimed, 0xB0, 64, 0)),
        "A's post-panic pedal-up must not release B: {log:?}"
    );
    fixture.messages.lock().unwrap().clear();

    // A disconnect/reset generation clears the ownership book too.
    let routed = fixture.port_b.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 62,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    fixture.port_a.shared.reset.fetch_add(1, Ordering::Release);
    let routed = fixture.port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 65,
            velocity: 100,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    assert!(
        log.iter()
            .any(|&(channel, command, note, _)| { channel == 1 && command == 0x90 && note == 65 }),
        "disconnect generation resets routing book: {log:?}"
    );
}

#[test]
fn pre_record_port_snapshots_seed_arrangement_and_session_take_initialization() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Snapshots start", Tempo::default());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.midi_mpe_recording = true;
    studio.next_id = 10;
    let node = Studio::track_midi_node(1).unwrap();
    let routed = |port: &str, event| RoutedMidi {
        port: Arc::from(port),
        event,
        time_ns: 0,
        node: Some(node),
        delivered: true,
        retrigger_release: None,
        delivery_id: 0,
    };
    for (port, bend, pressure, timbre) in [("Port A", 13_000, 80, 110), ("Port B", 7_000, 20, 30)] {
        studio.apply_routed_midi(routed(
            port,
            MidiInputEvent::PitchBend {
                channel: 1,
                value: bend,
            },
        ));
        studio.apply_routed_midi(routed(
            port,
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: pressure,
            },
        ));
        studio.apply_routed_midi(routed(
            port,
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: timbre,
            },
        ));
    }
    assert_eq!(studio.midi_expression_snapshots_for(1).len(), 2);

    // Arrangement uses the actual Studio start path.
    studio.computer_keyboard = true;
    let _transport = TestTransportGuard::enable();
    studio.playing = true;
    studio.playhead_frame = 0;
    studio.view = View::Arrangement;
    studio.start_midi_take(1);
    assert!(studio.midi_take.is_some(), "arrangement take started");
    studio.apply_routed_midi(routed(
        "Port A",
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
    ));
    studio.playhead_frame = 12_000;
    studio.apply_routed_midi(routed(
        "Port B",
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        },
    ));
    studio.playhead_frame = 24_000;
    studio.apply_routed_midi(routed(
        "Port A",
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
    ));
    studio.apply_routed_midi(routed(
        "Port B",
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 64,
        },
    ));
    let (_, clip, _) = studio.midi_take.take().unwrap().finish(24_000);
    let a = clip.notes.iter().find(|note| note.pitch == 60).unwrap();
    let b = clip.notes.iter().find(|note| note.pitch == 64).unwrap();
    let a_expression = a.expression.as_ref().unwrap();
    let b_expression = b.expression.as_ref().unwrap();
    assert_eq!(
        (
            a_expression.pitch[0].value,
            a_expression.pressure[0].value,
            a_expression.timbre[0].value
        ),
        (13_000, 80, 110),
        "arrangement take seeded A's snapshot"
    );
    assert_eq!(
        (
            b_expression.pitch[0].value,
            b_expression.pressure[0].value,
            b_expression.timbre[0].value
        ),
        (7_000, 20, 30),
        "arrangement take seeded B's independent snapshot"
    );

    // Session start builds through the same initial_midi_take helper.
    let mut session_take = studio.initial_midi_take(1, 0, None);
    session_take.note_on_from_port(1, 60, 90, 0, Arc::from("Port A"));
    session_take.note_on_from_port(1, 64, 100, 0, Arc::from("Port B"));
    session_take.note_off_from_port(1, 60, 12_000, &Arc::from("Port A"));
    session_take.note_off_from_port(1, 64, 12_000, &Arc::from("Port B"));
    let (_, clip, _) = session_take.finish(12_000);
    let a = clip.notes.iter().find(|note| note.pitch == 60).unwrap();
    let b = clip.notes.iter().find(|note| note.pitch == 64).unwrap();
    let a_expression = a.expression.as_ref().unwrap();
    let b_expression = b.expression.as_ref().unwrap();
    assert_eq!(
        (
            a_expression.pitch[0].value,
            a_expression.pressure[0].value,
            a_expression.timbre[0].value
        ),
        (13_000, 80, 110),
        "session take seeded A's snapshot"
    );
    assert_eq!(
        (
            b_expression.pitch[0].value,
            b_expression.pressure[0].value,
            b_expression.timbre[0].value
        ),
        (7_000, 20, 30),
        "session take seeded B's independent snapshot"
    );
}

#[test]
fn sixteenth_member_group_is_rejected_deterministically_and_disclosed() {
    let messages = Arc::new(Mutex::new(Vec::new()));
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Full members", Tempo::default());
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
    let mut node_spec = NodeSpec::midi(node);
    node_spec.source = Source::SoundFont {
        instrument: Box::new(MidiRecorder {
            messages: Arc::clone(&messages),
        }),
    };
    builder.add_node(node_spec).add_node(NodeSpec::master(9));
    builder.route(node, 9, 1.0);
    let (controller_engine, mut engine) = daw_engine::create_engine(builder.build().unwrap());
    let shared = studio.midi_live.clone();
    *shared.sender.lock().unwrap() = Some(controller_engine.live_midi_sender());
    let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
    for channel in 1..16 {
        targets.lock().unwrap()[channel] = (node, 1);
    }
    let mut port_a = LiveMidiRouter::with_port(
        shared.clone(),
        "Port A".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let mut port_b = LiveMidiRouter::with_port(
        shared,
        "Port B".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let time = live_clock_ns();
    for channel in 1..16u8 {
        let routed = port_a.route(
            MidiInputEvent::NoteOn {
                channel,
                note: 59 + channel,
                velocity: 90,
            },
            time,
        );
        assert!(
            routed.delivered,
            "initial member group {channel} must allocate"
        );
    }
    let rejected = port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 80,
            velocity: 100,
        },
        time,
    );
    assert!(
        !rejected.delivered,
        "sixteenth simultaneous member group cannot collide"
    );
    assert_eq!(
        rejected.node, None,
        "rejected member note is not sent to the engine"
    );
    studio.apply_routed_midi(rejected);
    assert!(
        studio
            .error
            .as_deref()
            .is_some_and(|error| error.contains("member channels")),
        "the unrepresentable collision must be disclosed: {:?}",
        studio.error
    );
    let mut block = [0.0_f32; 512];
    engine.process_interleaved_at(&mut block, 2, time + 10_000_000);
    let log = messages.lock().unwrap().clone();
    assert_eq!(
        log.iter()
            .filter(|(_, command, _, _)| *command == 0x90)
            .count(),
        15,
        "only the fifteen representable member notes reach the instrument: {log:?}"
    );
    assert!(!log.contains(&(1, 0x90, 80, 100)));

    // Releasing one group frees its channel deterministically.
    assert!(
        port_a
            .route(
                MidiInputEvent::NoteOff {
                    channel: 7,
                    note: 66
                },
                time + 1,
            )
            .delivered
    );
    let accepted = port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 80,
            velocity: 100,
        },
        time + 2,
    );
    assert!(
        accepted.delivered,
        "free channel 7 is allocated to the new group"
    );
    assert_eq!(accepted.node, Some(node));
    messages.lock().unwrap().clear();
    engine.process_interleaved_at(&mut block, 2, time + 20_000_000);
    let log = messages.lock().unwrap().clone();
    assert!(
        log.contains(&(7, 0x90, 80, 100)),
        "new group uses freed channel 7: {log:?}"
    );
    assert!(
        !log.iter().any(|(channel, command, note, _)| {
            *channel == 1 && *command == 0x90 && *note == 80
        }),
        "no silent fallback to source channel: {log:?}"
    );
}

#[test]
fn failed_first_noteon_and_sustain_delivery_release_strong_reservations() {
    for failed_sustain in [false, true] {
        let shared = LiveMidiShared::default();
        shared.mpe_recording.store(true, Ordering::Release);
        let targets = member_node_table(2);
        let mut port_a = LiveMidiRouter::with_port(
            shared.clone(),
            "Port A".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let time = live_clock_ns();
        for channel in 1..16u8 {
            let event = if failed_sustain {
                MidiInputEvent::Sustain {
                    channel,
                    value: 127,
                }
            } else {
                MidiInputEvent::NoteOn {
                    channel,
                    note: 60,
                    velocity: 90,
                }
            };
            let routed = port_a.route(event, time + u64::from(channel));
            assert!(!routed.delivered, "delivery must fail without an engine");
        }
        *shared.sender.lock().unwrap() = Some(engine_sender());
        let mut port_b = LiveMidiRouter::with_port(
            shared.clone(),
            "Port B".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let routed = port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            time + 100,
        );
        assert!(
            routed.delivered,
            "failed {} delivery leaked strong reservations",
            if failed_sustain {
                "sustain"
            } else {
                "first NoteOn"
            }
        );
        assert!(matches!(
            shared.take_note_route(&Arc::from("Port B"), time + 100, 1, 64),
            Some(RoutedMemberOutcome::Channel(1))
        ));
    }
}

#[test]
fn live_cc121_expands_mapped_rests_and_reclaims_member_sustain() {
    let mut fixture = member_router_fixture();
    let mut time = live_clock_ns();
    let routed = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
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
            value: 110,
        },
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
    ] {
        assert!(
            fixture
                .port_a
                .route(event, advance_router_time(&mut time))
                .delivered
        );
    }
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    let a_channel = log
        .iter()
        .find(|&&(_, command, note, _)| command == 0x90 && note == 60)
        .map(|&(channel, _, _, _)| channel)
        .unwrap_or_else(|| panic!("A note missing: {log:?}"));
    fixture.messages.lock().unwrap().clear();
    // Release the note but keep the pedal down: the strong sustain
    // reservation keeps the channel until CC121 clears it.
    assert!(
        fixture
            .port_a
            .route(
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60
                },
                advance_router_time(&mut time),
            )
            .delivered
    );
    let routed = fixture.port_a.route(
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 121,
            value: 0,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    for wanted in [
        (a_channel, 0xE0, 0, 64),
        (a_channel, 0xB0, 1, 0),
        (a_channel, 0xD0, 0, 0),
        (a_channel, 0xB0, 64, 0),
        (a_channel, 0xB0, 11, 127),
        (a_channel, 0xB0, 74, 64),
        (a_channel, 0xB0, 121, 0),
    ] {
        assert!(log.contains(&wanted), "CC121 missing {wanted:?}: {log:?}");
    }
    assert!(
        !log.iter().any(|&(channel, command, controller, value)| {
            channel == 0 && command == 0xB0 && (controller, value) == (64, 0)
        }),
        "member CC121 leaked a master pedal reset: {log:?}"
    );
    fixture.messages.lock().unwrap().clear();
    // The released sustain reservation no longer blocks the channel.
    let routed = fixture.port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    assert!(
        log.contains(&(a_channel, 0x90, 64, 100)),
        "B did not reclaim/reset: {log:?}"
    );
}

#[test]
fn recorded_member_sustain_preserves_channel_through_arrangement_and_export() {
    let mut fixture = member_router_fixture();
    let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    fixture.studio.midi_take = Some(take);
    let mut time = live_clock_ns();
    fixture.studio.playhead_frame = 0;
    let apply = |studio: &mut Studio, routed: RoutedMidi| {
        assert!(routed.delivered);
        studio.apply_routed_midi(routed);
    };
    let routed = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        advance_router_time(&mut time),
    );
    apply(&mut fixture.studio, routed);
    let routed = fixture.port_a.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
        advance_router_time(&mut time),
    );
    apply(&mut fixture.studio, routed);
    let routed = fixture.port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        },
        advance_router_time(&mut time),
    );
    apply(&mut fixture.studio, routed);
    let routed = fixture.port_b.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
        advance_router_time(&mut time),
    );
    apply(&mut fixture.studio, routed);
    fixture.studio.playhead_frame = 12_000;
    for (port, note) in [(&mut fixture.port_a, 60), (&mut fixture.port_b, 64)] {
        let routed = port.route(
            MidiInputEvent::NoteOff { channel: 1, note },
            advance_router_time(&mut time),
        );
        apply(&mut fixture.studio, routed);
    }
    fixture.studio.playhead_frame = 24_000;
    for port in [&mut fixture.port_a, &mut fixture.port_b] {
        let routed = port.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            },
            advance_router_time(&mut time),
        );
        apply(&mut fixture.studio, routed);
    }
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    assert!(
        log.contains(&(1, 0xB0, 64, 127)),
        "A sustain not on channel 1: {log:?}"
    );
    assert!(
        log.contains(&(2, 0xB0, 64, 127)),
        "B sustain not on channel 2: {log:?}"
    );
    assert!(!log.iter().any(|&(channel, command, controller, _)| {
        channel == 0 && command == 0xB0 && controller == 64
    }));
    let (_, clip, duration) = fixture.studio.midi_take.take().unwrap().finish(48_000);
    let mut lanes: Vec<_> = clip
        .controllers
        .iter()
        .filter(|lane| lane.target == ControllerTarget::Cc(64))
        .collect();
    assert_eq!(lanes.len(), 2, "member sustain lanes must stay split");
    lanes.sort_by_key(|lane| lane.midi_channel);
    assert_eq!(lanes[0].midi_channel, Some(1));
    assert_eq!(lanes[1].midi_channel, Some(2));
    for lane in lanes {
        assert!(lane.points.iter().all(|point| point.step));
        assert_eq!(
            ControllerTarget::Cc(64).to_raw(lane.points.first().unwrap().value),
            127
        );
        assert_eq!(
            ControllerTarget::Cc(64).to_raw(lane.points.last().unwrap().value),
            0
        );
    }
    fixture.studio.project.tracks[0].clips.clear();
    let clip_id = 100;
    fixture.studio.project.tracks[0].clips.push(Clip {
        id: clip_id,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(duration),
        kind: ClipKind::Midi(clip.clone()),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    fixture.studio.view = View::Arrangement;
    let events = fixture.studio.compiled_midi_events();
    let has = |channel: u8, value: u8| {
        events.iter().any(|(_, command)| {
            matches!(
                command,
                EngineCommand::LiveMidi {
                    channel: event_channel,
                    message: LiveMidiMessage::ControlChange(64, event_value),
                    ..
                } if *event_channel == channel && *event_value == value
            )
        })
    };
    assert!(
        has(1, 127) && has(2, 127),
        "Arrangement sustain lanes lost channel: {events:?}"
    );
    assert!(!has(0, 127), "recorded member sustain leaked onto master");
    let (bytes, _) = fixture.studio.midi_export_bytes(true).unwrap();
    let imported = daw_core::import_midi(&bytes).unwrap();
    let channel_1 = imported
        .tracks
        .iter()
        .find(|track| track.channel == 1)
        .unwrap_or_else(|| panic!("export missing channel 1: {imported:?}"));
    assert!(
        channel_1
            .clip
            .controller(ControllerTarget::Cc(64))
            .is_some(),
        "exported SMF lost channel-1 sustain"
    );
    assert!(
        imported
            .tracks
            .iter()
            .filter(|track| track.channel == 0)
            .all(|track| track.clip.controller(ControllerTarget::Cc(64)).is_none()),
        "exported SMF put member sustain on master: {imported:?}"
    );
}

#[test]
fn recorded_member_cc121_resets_sustain_lane_and_reclaims_effective_channel() {
    let mut fixture = member_router_fixture();
    let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    fixture.studio.midi_take = Some(take);
    let mut time = live_clock_ns();
    fixture.studio.playhead_frame = 0;
    let mut routed = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        advance_router_time(&mut time),
    );
    fixture.studio.apply_routed_midi(routed);
    routed = fixture.port_a.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
        advance_router_time(&mut time),
    );
    fixture.studio.apply_routed_midi(routed);
    routed = fixture.port_a.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        advance_router_time(&mut time),
    );
    fixture.studio.apply_routed_midi(routed);
    fixture.studio.playhead_frame = 12_000;
    routed = fixture.port_a.route(
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 121,
            value: 0,
        },
        advance_router_time(&mut time),
    );
    fixture.studio.apply_routed_midi(routed);
    let routed = fixture.port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        },
        advance_router_time(&mut time),
    );
    let b_route =
        fixture
            .port_b
            .shared
            .take_note_route(&Arc::from("Port B"), routed.time_ns, 1, 64);
    assert!(
        matches!(b_route, Some(RoutedMemberOutcome::Channel(1))),
        "CC121 must release the sustained member reservation: {b_route:?}"
    );
    let (_, clip, _) = fixture.studio.midi_take.take().unwrap().finish(48_000);
    let lane = clip
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(64))
        .expect("recorded sustain lane");
    assert_eq!(lane.midi_channel, Some(1));
    assert_eq!(
        lane.points
            .iter()
            .map(|point| (
                point.time.ticks(),
                ControllerTarget::Cc(64).to_raw(point.value)
            ))
            .collect::<Vec<_>>(),
        vec![(0, 127), (PPQ / 2 - 1, 127), (PPQ / 2, 0)],
        "member CC121 must record its neutral pedal reset at the reset tick"
    );
}

#[test]
fn pre_record_snapshot_reset_keeps_live_state_across_playback_start() {
    let mut fixture = member_router_fixture();
    let mut time = live_clock_ns();
    fixture.studio.playhead_frame = 0;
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
            value: 110,
        },
    ] {
        let routed = fixture.port_a.route(event, advance_router_time(&mut time));
        assert!(routed.delivered);
        fixture.studio.apply_routed_midi(routed);
    }
    let node = fixture._node;
    assert_eq!(fixture.studio.midi_expression_snapshots_for(1).len(), 1);
    fixture.studio.midi_reset_routing_preserving_expression();
    assert_eq!(
        fixture.studio.midi_expression_snapshots_for(1).len(),
        1,
        "playback-start reset must preserve UI snapshots"
    );
    assert_eq!(
        fixture
            .studio
            .midi_live
            .member_expression
            .lock()
            .unwrap()
            .get(&(node, Arc::from("Port A"), 1))
            .map(|state| (state.pitch, state.pressure, state.timbre)),
        Some((13_000, 80, 110)),
        "playback-start reset must restore live router state"
    );
    let routed = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    fixture.studio.apply_routed_midi(routed);
}
#[test]
fn shared_route_lock_orders_release_and_panic_before_reassignment() {
    for panic in [false, true] {
        let mut fixture = member_router_fixture();
        let base = live_clock_ns();
        let routed = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            base,
        );
        assert!(routed.delivered);
        let shared = fixture.port_a.shared.clone();
        let (paused_tx, paused_rx) = std::sync::mpsc::sync_channel(0);
        let (resume_tx, resume_rx) = std::sync::mpsc::sync_channel(0);
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(0);
        let first_locked = Arc::new(AtomicBool::new(false));
        let point = if panic {
            "panic_before_send"
        } else {
            "noteoff_before_send"
        };
        let hook_first = Arc::clone(&first_locked);
        *shared.route_hook.lock().unwrap() = Some(Box::new(move |point_now| {
            if point_now == "route_locked" {
                if hook_first.swap(true, Ordering::SeqCst) {
                    let _ = entered_tx.try_send(());
                }
            } else if point_now == point {
                let _ = paused_tx.send(());
                let _ = resume_rx.recv();
            }
        }));
        let mut port_a = fixture.port_a;
        let mut port_b = fixture.port_b;
        let a_time = base + 100;
        let a_handle = std::thread::spawn(move || {
            let event = if panic {
                MidiInputEvent::AllNotesOff { channel: 1 }
            } else {
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                }
            };
            let routed = port_a.route(event, a_time);
            assert!(routed.delivered, "A event failed: {routed:?}");
        });
        paused_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("A did not reach its pause point");
        let b_time = base + 200;
        let b_handle = std::thread::spawn(move || {
            let routed = port_b.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 64,
                    velocity: 100,
                },
                b_time,
            );
            assert!(routed.delivered, "B event failed: {routed:?}");
            routed
        });
        let entered_early = entered_rx.recv_timeout(Duration::from_millis(80)).is_ok();
        let _ = resume_tx.send(());
        a_handle.join().unwrap();
        let _ = b_handle.join().unwrap();
        assert!(
            !entered_early,
            "port B entered routing before A finished (panic={panic})"
        );
        assert!(matches!(
            shared.take_note_route(&Arc::from("Port B"), b_time, 1, 64),
            Some(RoutedMemberOutcome::Channel(1))
        ));
        process_engine(&mut fixture.engine, base + 10_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let a_done = log
            .iter()
            .position(|&(channel, command, note, value)| {
                channel == 1
                    && if panic {
                        command == 0xB0 && note == 120 && value == 0
                    } else {
                        command == 0x80 && note == 60
                    }
            })
            .unwrap_or_else(|| panic!("A release/panic missing: {log:?}"));
        let b_note = log
            .iter()
            .position(|&(channel, command, note, velocity)| {
                channel == 1 && command == 0x90 && note == 64 && velocity == 100
            })
            .unwrap_or_else(|| panic!("B note missing: {log:?}"));
        assert!(
            a_done < b_note,
            "A's late release/panic landed after B reassigned channel (panic={panic}): {log:?}"
        );
    }
}

#[test]
fn shared_route_lock_keeps_controller_restoration_and_note_contiguous() {
    let mut fixture = member_router_fixture();
    let base = live_clock_ns();
    let shared = fixture.port_a.shared.clone();
    let (paused_tx, paused_rx) = std::sync::mpsc::sync_channel(0);
    let (resume_tx, resume_rx) = std::sync::mpsc::sync_channel(0);
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(0);
    let first_locked = Arc::new(AtomicBool::new(false));
    let restore_paused = Arc::new(AtomicBool::new(false));
    let hook_first = Arc::clone(&first_locked);
    let hook_paused = Arc::clone(&restore_paused);
    *shared.route_hook.lock().unwrap() = Some(Box::new(move |point| {
        if point == "route_locked" {
            if hook_first.swap(true, Ordering::SeqCst) {
                let _ = entered_tx.try_send(());
            }
        } else if point == "restore_after_first" && !hook_paused.swap(true, Ordering::SeqCst) {
            let _ = paused_tx.send(());
            let _ = resume_rx.recv();
        }
    }));
    let mut port_a = fixture.port_a;
    let mut port_b = fixture.port_b;
    let a_time = base + 100;
    let a_handle = std::thread::spawn(move || {
        let routed = port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            a_time,
        );
        assert!(routed.delivered);
    });
    paused_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("A did not pause during restoration");
    let b_time = base + 200;
    let b_handle = std::thread::spawn(move || {
        let routed = port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            b_time,
        );
        assert!(routed.delivered);
        routed
    });
    let entered_early = entered_rx.recv_timeout(Duration::from_millis(80)).is_ok();
    let _ = resume_tx.send(());
    a_handle.join().unwrap();
    let _ = b_handle.join().unwrap();
    assert!(
        !entered_early,
        "port B interleaved while A was sending controller restoration"
    );
    process_engine(&mut fixture.engine, base + 10_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    let a_bend = log
        .iter()
        .position(|&(channel, command, d1, d2)| {
            channel == 1 && command == 0xE0 && (u16::from(d1) | (u16::from(d2) << 7)) == 8192
        })
        .expect("A restore bend missing");
    let a_note = log
        .iter()
        .position(|&(channel, command, note, velocity)| {
            channel == 1 && command == 0x90 && note == 60 && velocity == 90
        })
        .expect("A note missing");
    let b_channel = log
        .iter()
        .find(|&&(_, command, note, _)| command == 0x90 && note == 64)
        .map(|&(channel, _, _, _)| channel)
        .expect("B note missing");
    assert_ne!(b_channel, 1, "A's held channel was not protected");
    assert!(
        log[a_bend..a_note]
            .iter()
            .all(|&(channel, _, _, _)| channel == 1),
        "another port interleaved into restoration: {log:?}"
    );
    let b_first = log
        .iter()
        .position(|&(channel, _, _, _)| channel == b_channel)
        .unwrap();
    assert!(
        b_first > a_note,
        "B controller restoration/note ran before A finished its transaction: {log:?}"
    );
}
#[test]
fn emergency_release_keeps_independent_ports_identical_pitch_and_sustain() {
    #[derive(Debug, Default)]
    struct PanicRecorder {
        log: MidiLog,
        panics: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl daw_engine::instruments::Instrument for PanicRecorder {
        fn render(&mut self, _left: &mut [f32], _right: &mut [f32]) {}
        fn note_on(&mut self, _note: u8, _velocity: u8) {}
        fn note_off(&mut self, _note: u8) {}
        fn pitch_bend(&mut self, _value: u16) {}
        fn control_change(&mut self, _controller: u8, _value: u8) {}
        fn program_change(&mut self, _program: u8) {}
        fn all_notes_off(&mut self) {
            self.panics.fetch_add(1, Ordering::SeqCst);
        }
        fn reset(&mut self) {}
        fn midi_message(&mut self, channel: u8, command: u8, data1: u8, data2: u8) {
            self.log
                .lock()
                .unwrap()
                .push((channel, command, data1, data2));
        }
    }
    let log = Arc::new(Mutex::new(Vec::new()));
    let panics = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut studio = Studio::with_sample_rate(48_000);
    studio.backend = Backend::Alsa;
    studio.project = Project::new("Emergency ports", Tempo::default());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.midi_mpe_recording = true;
    studio.next_id = 10;
    studio.view = View::Arrangement;
    let node = Studio::track_midi_node(1).unwrap();
    let mut builder = GraphBuilder::new(48_000);
    let mut spec = NodeSpec::midi(node);
    spec.source = Source::SoundFont {
        instrument: Box::new(PanicRecorder {
            log: Arc::clone(&log),
            panics: Arc::clone(&panics),
        }),
    };
    builder.add_node(spec).add_node(NodeSpec::master(9));
    builder.route(node, 9, 1.0);
    let config = DriverConfig {
        backend_preference: Backend::Alsa,
        promote_realtime: false,
        ..DriverConfig::default()
    };
    let driver = AudioDriver::start(builder.build().unwrap(), &config)
        .expect("private ALSA null playback driver");
    studio.driver = Some(driver);
    studio.sync_live_midi();
    let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
    for channel in 1..16 {
        targets.lock().unwrap()[channel] = (node, 1);
    }
    let mut port_a = LiveMidiRouter::with_port(
        studio.midi_live.clone(),
        "Port A".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let mut port_b = LiveMidiRouter::with_port(
        studio.midi_live.clone(),
        "Port B".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let mut time = live_clock_ns();
    let mut routed = port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    studio.apply_routed_midi(routed);
    routed = port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    studio.apply_routed_midi(routed);
    assert_eq!(
        studio.midi_held.len(),
        2,
        "two independent ports hold the same pitch"
    );
    routed = port_a.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        advance_router_time(&mut time),
    );
    assert!(routed.delivered);
    studio.apply_routed_midi(routed);
    assert_eq!(
        studio.midi_held.len(),
        1,
        "releasing A must leave B's identical-pitch note mirrored"
    );
    assert!(studio.midi_held.contains_key(&(Arc::from("Port B"), 1, 60)));
    studio.midi_release_held_notes();
    let deadline = Instant::now() + Duration::from_secs(2);
    while panics.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        panics.load(Ordering::SeqCst) > 0,
        "emergency release must panic the node still holding B's note"
    );
    assert!(studio.midi_held.is_empty());
    for (port, value) in [(&mut port_a, 127), (&mut port_b, 127)] {
        let routed = port.route(
            MidiInputEvent::Sustain { channel: 1, value },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        studio.apply_routed_midi(routed);
    }
    assert_eq!(
        studio.midi_sustain_node.len(),
        2,
        "sustain ownership must stay port-specific"
    );
    assert!(
        studio
            .midi_sustain_node
            .contains_key(&(Arc::from("Port A"), 1))
    );
    assert!(
        studio
            .midi_sustain_node
            .contains_key(&(Arc::from("Port B"), 1))
    );
    studio.midi_release_held_notes();
    assert!(studio.midi_sustain_node.is_empty());
    studio.drop_all_drivers();
}

#[test]
fn inverted_timestamps_preserve_engine_order_across_owner_reassignment() {
    for panic in [false, true] {
        let mut fixture = member_router_fixture();
        let base = live_clock_ns();
        let routed = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            base,
        );
        assert!(routed.delivered);
        let a_time = base + 200_000;
        let b_time = base + 100_000;
        let a_routed = fixture.port_a.route(
            if panic {
                MidiInputEvent::AllNotesOff { channel: 1 }
            } else {
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                }
            },
            a_time,
        );
        assert!(a_routed.delivered, "A release/panic failed: {a_routed:?}");
        // B stamped earlier but only acquires the released channel after
        // A's later-stamped release/panic transaction completed.
        let b_routed = fixture.port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            b_time,
        );
        assert!(b_routed.delivered, "B note failed: {b_routed:?}");
        assert!(
            b_routed.time_ns >= a_time,
            "ordered delivery timestamp must reach the notice: {:?} vs {a_time}",
            b_routed.time_ns
        );
        assert!(
            matches!(
                fixture.port_b.shared.take_note_route(
                    &Arc::from("Port B"),
                    b_routed.time_ns,
                    1,
                    60
                ),
                Some(RoutedMemberOutcome::Channel(1))
            ),
            "B should reclaim channel 1 (panic={panic})"
        );
        process_engine(&mut fixture.engine, base + 10_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let a_done = log
            .iter()
            .position(|&(channel, command, data1, data2)| {
                channel == 1
                    && if panic {
                        command == 0xB0 && data1 == 120 && data2 == 0
                    } else {
                        command == 0x80 && data1 == 60
                    }
            })
            .unwrap_or_else(|| panic!("A release/panic missing (panic={panic}): {log:?}"));
        let b_note = log
            .iter()
            .position(|&(channel, command, data1, data2)| {
                channel == 1 && command == 0x90 && data1 == 60 && data2 == 100
            })
            .unwrap_or_else(|| panic!("B note missing (panic={panic}): {log:?}"));
        let restore_bend = log
            .iter()
            .enumerate()
            .skip(a_done + 1)
            .find(|&(_, &(channel, command, data1, data2))| {
                channel == 1
                    && command == 0xE0
                    && (u16::from(data1) | (u16::from(data2) << 7)) == 8192
            })
            .map(|(index, _)| index)
            .unwrap_or_else(|| panic!("B restoration bend missing (panic={panic}): {log:?}"));
        assert!(
            a_done < restore_bend && restore_bend < b_note,
            "inverted timestamp reordered ownership transaction (panic={panic}): {log:?}"
        );
    }
}

#[test]
fn overflow_and_disconnect_panic_unmirrored_delivered_destinations_and_drain_stale_notices() {
    #[derive(Debug, Default)]
    struct PanicRecorder {
        panics: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl daw_engine::instruments::Instrument for PanicRecorder {
        fn render(&mut self, _left: &mut [f32], _right: &mut [f32]) {}
        fn note_on(&mut self, _note: u8, _velocity: u8) {}
        fn note_off(&mut self, _note: u8) {}
        fn pitch_bend(&mut self, _value: u16) {}
        fn control_change(&mut self, _controller: u8, _value: u8) {}
        fn program_change(&mut self, _program: u8) {}
        fn all_notes_off(&mut self) {
            self.panics.fetch_add(1, Ordering::SeqCst);
        }
        fn reset(&mut self) {}
        fn midi_message(&mut self, _: u8, _: u8, _: u8, _: u8) {}
    }
    for overflow in [true, false] {
        let panics = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut studio = Studio::with_sample_rate(48_000);
        studio.backend = Backend::Alsa;
        studio.project = Project::new("Unsaved destination", Tempo::default());
        studio.view = View::Arrangement;
        studio.playing = true;
        // No project MIDI track: the destination exists only in the live
        // router's authoritative ownership/ledger.
        let node = 77;
        let mut builder = GraphBuilder::new(48_000);
        let mut spec = NodeSpec::midi(node);
        spec.source = Source::SoundFont {
            instrument: Box::new(PanicRecorder {
                panics: Arc::clone(&panics),
            }),
        };
        builder.add_node(spec).add_node(NodeSpec::master(9));
        builder.route(node, 9, 1.0);
        let config = DriverConfig {
            backend_preference: Backend::Alsa,
            promote_realtime: false,
            ..DriverConfig::default()
        };
        let driver = AudioDriver::start(builder.build().unwrap(), &config)
            .expect("private ALSA null playback driver");
        studio.driver = Some(driver);
        studio.sync_live_midi();
        let mut router = LiveMidiRouter::with_port(
            studio.midi_live.clone(),
            "Port A".into(),
            table(&[(0, node, 1)]),
            Arc::new(AtomicBool::new(true)),
        );
        let routed = router.route(
            MidiInputEvent::NoteOn {
                channel: 0,
                note: 60,
                velocity: 90,
            },
            live_clock_ns(),
        );
        assert!(routed.delivered);
        assert!(
            studio.midi_held.is_empty(),
            "notice intentionally unmirrored"
        );
        let (stale_tx, stale_rx) = std::sync::mpsc::sync_channel::<RoutedMidi>(2048);
        for index in 0..1500 {
            stale_tx
                .send(RoutedMidi {
                    port: Arc::from("Virtual"),
                    event: MidiInputEvent::NoteOn {
                        channel: 0,
                        note: (index % 120) as u8,
                        velocity: 100,
                    },
                    time_ns: index as u64,
                    node: Some(node),
                    delivered: true,
                    retrigger_release: None,
                    delivery_id: 0,
                })
                .unwrap();
        }
        studio.midi_receivers.push(("Virtual".into(), stale_rx));
        if overflow {
            studio.midi_overflow.store(true, Ordering::Release);
            studio.poll_midi_events();
            let receiver = &studio.midi_receivers[0].1;
            assert!(
                receiver.try_recv().is_err(),
                "overflow recovery must drain every old-generation notice"
            );
        } else {
            studio.midi_disconnect_port("Virtual", true);
        }
        assert!(studio.midi_held.is_empty());
        assert_eq!(studio.midi_sustain_node.len(), 0);
        let deadline = Instant::now() + Duration::from_secs(2);
        while panics.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            panics.load(Ordering::SeqCst) > 0,
            "unmirrored delivered note was not panicked (overflow={overflow})"
        );
        studio.drop_all_drivers();
    }
}

#[test]
fn batched_live_resets_do_not_erase_newer_router_expression_on_reassignment() {
    for panic in [false, true] {
        let mut fixture = member_router_fixture();
        let mut time = live_clock_ns();
        fixture.studio.playhead_frame = 0;
        let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        fixture.studio.midi_take = Some(take);
        let mut routed = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        fixture.studio.apply_routed_midi(routed);
        routed = fixture.port_a.route(
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 10_000,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        fixture.studio.apply_routed_midi(routed);
        routed = fixture.port_a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        fixture.studio.apply_routed_midi(routed);
        let reset_routed = fixture.port_a.route(
            if panic {
                MidiInputEvent::AllNotesOff { channel: 1 }
            } else {
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 121,
                    value: 0,
                }
            },
            advance_router_time(&mut time),
        );
        assert!(reset_routed.delivered);
        let bend_routed = fixture.port_a.route(
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 13_000,
            },
            advance_router_time(&mut time),
        );
        assert!(bend_routed.delivered);
        // Process both historical notices in one UI poll.
        fixture.studio.playhead_frame = 12_000;
        fixture.studio.apply_routed_midi(reset_routed);
        fixture.studio.apply_routed_midi(bend_routed);
        assert_eq!(
            fixture
                .studio
                .midi_live
                .member_expression
                .lock()
                .unwrap()
                .get(&(fixture._node, Arc::from("Port A"), 1))
                .map(|state| state.pitch),
            Some(13_000),
            "delayed reset erased the newer router expression (panic={panic})"
        );
        assert_eq!(
            fixture
                .studio
                .midi_mpe_snapshots
                .get(&(fixture._node, Arc::from("Port A"), 1))
                .map(|state| state.0),
            Some(13_000)
        );
        fixture.studio.playhead_frame = 24_000;
        let b_routed = fixture.port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            advance_router_time(&mut time),
        );
        assert!(b_routed.delivered);
        fixture.studio.apply_routed_midi(b_routed);
        fixture.studio.playhead_frame = 36_000;
        let a_again = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 65,
                velocity: 100,
            },
            advance_router_time(&mut time),
        );
        assert!(a_again.delivered);
        fixture.studio.apply_routed_midi(a_again);
        process_engine(&mut fixture.engine, time + 10_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let restore = log
            .iter()
            .position(|&(channel, command, data1, data2)| {
                channel == 2
                    && command == 0xE0
                    && (u16::from(data1) | (u16::from(data2) << 7)) == 13_000
            })
            .unwrap_or_else(|| panic!("channel-2 restore lost 13000: {log:?}"));
        let note = log
            .iter()
            .position(|&(channel, command, data1, data2)| {
                channel == 2 && command == 0x90 && data1 == 65 && data2 == 100
            })
            .unwrap_or_else(|| panic!("channel-2 note missing: {log:?}"));
        assert!(
            restore < note,
            "restore must precede reallocated note: {log:?}"
        );
        let off_a = fixture.port_a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 65,
            },
            advance_router_time(&mut time),
        );
        assert!(off_a.delivered);
        fixture.studio.apply_routed_midi(off_a);
        let off_b = fixture.port_b.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 64,
            },
            advance_router_time(&mut time),
        );
        assert!(off_b.delivered);
        fixture.studio.apply_routed_midi(off_b);
        let (_, clip, _) = fixture.studio.midi_take.take().unwrap().finish(48_000);
        let recorded = clip
            .notes
            .iter()
            .find(|note| note.pitch == 65)
            .expect("recorded A re-entry");
        let expression = recorded.expression.as_ref().expect("A expression");
        assert_eq!(expression.channel, Some(2));
        assert_eq!(
            expression.pitch.first().map(|point| point.value),
            Some(13_000),
            "recorded A re-entry must start from the batched live gesture"
        );
    }
}

#[test]
fn cc121_follows_saved_member_pedal_destination_after_reroute() {
    for available in [true, false] {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Reroute", Tempo::default());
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
        studio.view = View::Arrangement;
        let node1 = Studio::track_midi_node(1).unwrap();
        let node2 = Studio::track_midi_node(2).unwrap();
        let log1: MidiLog = Arc::new(Mutex::new(Vec::new()));
        let log2: MidiLog = Arc::new(Mutex::new(Vec::new()));
        let mut builder = GraphBuilder::new(48_000);
        let mut spec1 = NodeSpec::midi(node1);
        spec1.source = Source::SoundFont {
            instrument: Box::new(MidiRecorder {
                messages: Arc::clone(&log1),
            }),
        };
        let mut spec2 = NodeSpec::midi(node2);
        spec2.source = Source::SoundFont {
            instrument: Box::new(MidiRecorder {
                messages: Arc::clone(&log2),
            }),
        };
        builder
            .add_node(spec1)
            .add_node(spec2)
            .add_node(NodeSpec::master(9));
        builder.route(node1, 9, 1.0).route(node2, 9, 1.0);
        let (controller, mut engine) = daw_engine::create_engine(builder.build().unwrap());
        studio.sync_live_midi();
        let shared = studio.midi_live.clone();
        *shared.sender.lock().unwrap() = Some(controller.live_midi_sender());
        let table_a = table(&[(1, node1, 1)]);
        let table_b = table(&[(1, node1, 1)]);
        let mut port_a = LiveMidiRouter::with_port(
            shared.clone(),
            "Port A".into(),
            Arc::clone(&table_a),
            Arc::new(AtomicBool::new(true)),
        );
        let mut port_b = LiveMidiRouter::with_port(
            shared.clone(),
            "Port B".into(),
            table_b,
            Arc::new(AtomicBool::new(true)),
        );
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        studio.midi_take = Some(take);
        let mut time = live_clock_ns();
        studio.playhead_frame = 0;
        let mut routed = port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        studio.apply_routed_midi(routed);
        routed = port_a.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        studio.apply_routed_midi(routed);
        assert!(
            studio
                .midi_sustain_node
                .contains_key(&(Arc::from("Port A"), 1))
        );
        routed = port_a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        studio.apply_routed_midi(routed);
        table_a.lock().unwrap()[1] = if available {
            (node2, 2)
        } else {
            (NO_MIDI_NODE, 0)
        };
        studio.playhead_frame = 12_000;
        routed = port_a.route(
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 121,
                value: 0,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered, "CC121 must reset the saved pedal node");
        studio.apply_routed_midi(routed);
        assert!(
            !studio
                .midi_sustain_node
                .contains_key(&(Arc::from("Port A"), 1)),
            "UI pedal mirror must clear after CC121 (available={available})"
        );
        let (_, clip, _) = studio.midi_take.take().unwrap().finish(24_000);
        let sustain = clip
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
            .expect("recorded member sustain lane");
        assert_eq!(
            ControllerTarget::Cc(64).to_raw(sustain.points.last().unwrap().value),
            0,
            "CC121 take reset must reach the saved member sustain lane"
        );
        let b_time = advance_router_time(&mut time);
        let b_routed = port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            b_time,
        );
        assert!(b_routed.delivered);
        assert!(
            matches!(
                shared.take_note_route(&Arc::from("Port B"), b_time, 1, 64),
                Some(RoutedMemberOutcome::Channel(1))
            ),
            "saved node channel 1 must be reclaimed (available={available})"
        );
        process_engine(&mut engine, time + 10_000_000);
        let log1 = log1.lock().unwrap().clone();
        let log2 = log2.lock().unwrap().clone();
        assert!(
            log1.contains(&(1, 0xB0, 64, 0)) && log1.contains(&(1, 0xB0, 121, 0)),
            "saved pedal destination did not receive CC121 rests: {log1:?}"
        );
        assert!(log1.contains(&(1, 0x90, 64, 100)));
        if available {
            assert!(
                log2.contains(&(1, 0xB0, 121, 0)),
                "current rerouted destination did not receive CC121: {log2:?}"
            );
        } else {
            assert!(
                log2.is_empty(),
                "unavailable target should not receive resets: {log2:?}"
            );
        }
    }
}

#[test]
fn saturated_engine_queue_records_failed_channel_panic_destinations_for_recovery() {
    use daw_engine::LIVE_MIDI_CAPACITY;
    for complete in [false, true] {
        let shared = LiveMidiShared::default();
        shared.mpe_recording.store(true, Ordering::Release);
        let sender = engine_sender();
        *shared.sender.lock().unwrap() = Some(sender.clone());
        let targets = table(&[(1, 2, 1)]);
        let mut router = LiveMidiRouter::with_port(
            shared.clone(),
            "Port A".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let base = live_clock_ns();
        let first = router.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            base,
        );
        assert!(first.delivered);
        targets.lock().unwrap()[1] = (3, 2);
        let second = router.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 92,
            },
            base + 1,
        );
        assert!(second.delivered);
        // Two fresh member bindings send 3 restore messages and a note each.
        let used = 8usize;
        let free = if complete { 0 } else { 3 };
        let capacity = LIVE_MIDI_CAPACITY;
        assert!(capacity > used + free);
        for _ in 0..capacity - used - free {
            assert!(sender.send(TimedLiveMidi {
                time_ns: 0,
                node: 99,
                channel: 0,
                message: daw_engine::live_plugin::LiveMidiMessage::NoteOff(0),
                generation: 0,
                delivery_id: 0,
            }));
        }
        let routed = router.route(MidiInputEvent::AllNotesOff { channel: 1 }, base + 2);
        assert!(!routed.delivered, "complete={complete}");
        // Three free slots would take node 2's messages, but a panic shares
        // one delivery ID: none of it may be published without the rest.
        assert_eq!(routed.node, Some(2), "complete={complete}");
        let mut free_after = 0;
        while sender.send(TimedLiveMidi {
            time_ns: 0,
            node: 99,
            channel: 0,
            message: daw_engine::live_plugin::LiveMidiMessage::NoteOff(0),
            generation: 0,
            delivery_id: 0,
        }) {
            free_after += 1;
            assert!(free_after <= capacity);
        }
        assert_eq!(free_after, free, "complete={complete}");
        let controls = shared.take_control_routes(&Arc::from("Port A"), routed.time_ns, 1, 2, 0);
        assert_eq!(controls, vec![(2, 1), (3, 1)], "complete={complete}");
        let mut studio = Studio::with_sample_rate(48_000);
        studio.midi_live = shared.clone();
        studio.midi_pending_panics.clear();
        studio.midi_collect_failed_destinations();
        let mut failed: Vec<u32> = studio.midi_pending_panics.iter().copied().collect();
        failed.sort_unstable();
        assert_eq!(
            failed,
            vec![2, 3],
            "failed channel panic destinations must enter the retry set (complete={complete})"
        );
    }
}

#[test]
fn pending_failed_destination_panic_is_delivered_on_retry() {
    #[derive(Debug, Default)]
    struct PanicRecorder {
        panics: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl daw_engine::instruments::Instrument for PanicRecorder {
        fn render(&mut self, _left: &mut [f32], _right: &mut [f32]) {}
        fn note_on(&mut self, _note: u8, _velocity: u8) {}
        fn note_off(&mut self, _note: u8) {}
        fn pitch_bend(&mut self, _value: u16) {}
        fn control_change(&mut self, _controller: u8, _value: u8) {}
        fn program_change(&mut self, _program: u8) {}
        fn all_notes_off(&mut self) {
            self.panics.fetch_add(1, Ordering::SeqCst);
        }
        fn reset(&mut self) {}
        fn midi_message(&mut self, _: u8, _: u8, _: u8, _: u8) {}
    }
    let panics = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let active_panics = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut studio = Studio::with_sample_rate(48_000);
    studio.backend = Backend::Alsa;
    studio.project = Project::new("Failed panic retry", Tempo::default());
    studio.view = View::Arrangement;
    studio.playing = true;
    let node = 77;
    let mut builder = GraphBuilder::new(48_000);
    let mut spec = NodeSpec::midi(node);
    spec.source = Source::SoundFont {
        instrument: Box::new(PanicRecorder {
            panics: Arc::clone(&panics),
        }),
    };
    let mut active_spec = NodeSpec::midi(node + 1);
    active_spec.source = Source::SoundFont {
        instrument: Box::new(PanicRecorder {
            panics: Arc::clone(&active_panics),
        }),
    };
    builder
        .add_node(spec)
        .add_node(active_spec)
        .add_node(NodeSpec::master(9));
    builder.route(node, 9, 1.0).route(node + 1, 9, 1.0);
    let config = DriverConfig {
        backend_preference: Backend::Alsa,
        promote_realtime: false,
        ..DriverConfig::default()
    };
    let driver = AudioDriver::start(builder.build().unwrap(), &config)
        .expect("private ALSA null playback driver");
    studio.driver = Some(driver);
    studio.midi_pending_panics.insert(node);
    // The global recovery fence invalidates already-accepted live work
    // for this other active destination too, so it must also be silenced.
    studio
        .midi_live
        .active_destinations
        .lock()
        .unwrap()
        .insert(node + 1);
    studio.midi_retry_panics();
    assert!(
        studio.midi_pending_panics.contains(&node),
        "recovery obligation stays retained until the callback acknowledges it"
    );
    assert!(studio.midi_panics_sent.contains_key(&node));
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        studio.midi_retry_panics();
        if panics.load(Ordering::SeqCst) > 0
            && active_panics.load(Ordering::SeqCst) > 0
            && studio.midi_pending_panics.is_empty()
            && studio.midi_panics_sent.is_empty()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(panics.load(Ordering::SeqCst) > 0);
    assert!(
        active_panics.load(Ordering::SeqCst) > 0,
        "global recovery fence must silence other active destinations"
    );
    assert!(studio.midi_pending_panics.is_empty());
    assert!(studio.midi_panics_sent.is_empty());
    studio.drop_all_drivers();
}

#[test]
fn ordered_cross_port_notices_keep_member_controller_gestures() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Ordered notices", Tempo::default());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.midi_mpe_recording = true;
    studio.sync_live_midi();
    let node = Studio::track_midi_node(1).unwrap();
    let sender = engine_sender();
    *studio.midi_live.sender.lock().unwrap() = Some(sender.clone());
    let targets = table(&[(1, node, 1)]);
    let mut port_a = LiveMidiRouter::with_port(
        studio.midi_live.clone(),
        "Port A".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let mut port_b = LiveMidiRouter::with_port(
        studio.midi_live.clone(),
        "Port B".into(),
        targets,
        Arc::new(AtomicBool::new(true)),
    );
    let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    studio.midi_take = Some(take);
    let base = live_clock_ns();
    assert!(port_a.route_ordered(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
        base,
    ));
    assert!(port_a.route_ordered(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 0,
        },
        base + 100_000_000,
    ));
    assert!(port_b.route_ordered(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
        base + 200_000_000,
    ));
    let history = studio
        .midi_live
        .capture
        .lock()
        .unwrap()
        .history
        .for_node(node, base + 300_000_000);
    assert_eq!(
        history.len(),
        9,
        "three original events plus three ownership restores per new owner"
    );
    assert!(
        history
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence)
    );
    studio.poll_midi_events();
    let (_, clip, _) = studio.midi_take.take().unwrap().finish(24_000);
    let lane = clip
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
        .expect("recorded sustain lane");
    assert_eq!(
        ControllerTarget::Cc(64).to_raw(lane.points.last().unwrap().value),
        127,
        "the last transaction is B's pedal-down, not A's earlier pedal-up"
    );
    // Retrospective capture replays the same authoritative sequence at
    // distinct recorded frames.
    studio.capture_recent_midi(base + 300_000_000);
    assert!(studio.error.is_none(), "{:?}", studio.error);
    let ClipKind::Midi(retrospective) = &studio.project.tracks[0].clips[0].kind else {
        panic!("expected captured MIDI clip")
    };
    let lane = retrospective
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
        .expect("retrospective sustain lane");
    let values: Vec<u16> = lane
        .points
        .iter()
        .map(|point| ControllerTarget::Cc(64).to_raw(point.value))
        .collect();
    assert_eq!(values, vec![127, 0, 127]);
    let ticks: Vec<i64> = lane.points.iter().map(|point| point.time.ticks()).collect();
    assert_eq!(ticks, vec![0, 192, 384]);
}

#[test]
fn unowned_member_panic_does_not_reset_another_ports_recorded_pedal_lane() {
    let mut fixture = member_router_fixture();
    let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    fixture.studio.midi_take = Some(take);
    fixture.studio.playhead_frame = 0;
    let mut time = live_clock_ns();
    let sustain = fixture.port_a.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
        advance_router_time(&mut time),
    );
    assert!(sustain.delivered);
    fixture.studio.apply_routed_midi(sustain);
    let unowned_panic = fixture.port_b.route(
        MidiInputEvent::AllNotesOff { channel: 1 },
        advance_router_time(&mut time),
    );
    assert!(unowned_panic.delivered);
    assert_eq!(unowned_panic.node, None);
    fixture.studio.apply_routed_midi(unowned_panic);
    let (_, clip, _) = fixture.studio.midi_take.take().unwrap().finish(24_000);
    let lane = clip
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
        .expect("A recorded member pedal lane");
    assert!(
        lane.points
            .iter()
            .all(|point| ControllerTarget::Cc(64).to_raw(point.value) == 127),
        "unowned B panic inserted a pedal-up into A's lane: {:?}",
        lane.points
    );
}

#[test]
fn external_member_cc121_and_pedal_release_follow_routes_after_selection_changes() {
    for use_cc121 in [true, false] {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("Hardware redirect", Tempo::default());
        let mut a = Track::new(1, "A", TrackKind::Midi);
        a.midi_out = Some(daw_core::midi_map::MidiOutRoute {
            port: "Out A".into(),
            channel: 2,
            return_input: None,
            return_offset_ms: 0.0,
        });
        let mut b = Track::new(2, "B", TrackKind::Midi);
        b.midi_out = Some(daw_core::midi_map::MidiOutRoute {
            port: "Out B".into(),
            channel: 5,
            return_input: None,
            return_offset_ms: 0.0,
        });
        studio.project.tracks.push(a);
        studio.project.tracks.push(b);
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        studio.sync_live_midi();
        let node_a = Studio::track_midi_node(1).unwrap();
        let node_b = Studio::track_midi_node(2).unwrap();
        let sender = engine_sender();
        *studio.midi_live.sender.lock().unwrap() = Some(sender.clone());
        let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        for channel in 1..16 {
            targets.lock().unwrap()[channel] = (node_a, 1);
        }
        let mut router = LiveMidiRouter::with_port(
            studio.midi_live.clone(),
            "Port A".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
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
            let routed = router.route(event, at);
            assert!(routed.delivered, "{event:?}");
            studio.apply_routed_midi(routed);
        }
        // The saved pedal output must remain the original port/channel,
        // not a later edit to the track's route.
        studio.project.tracks[0].midi_out = Some(daw_core::midi_map::MidiOutRoute {
            port: "Out A New".into(),
            channel: 9,
            return_input: None,
            return_offset_ms: 0.0,
        });
        studio.selected_track = Some(2);
        studio.sync_live_midi();
        *studio.midi_live.sender.lock().unwrap() = Some(sender.clone());
        for channel in 1..16 {
            targets.lock().unwrap()[channel] = (node_b, 2);
        }
        let _ = test_hardware_take();
        test_hardware_begin();
        let release = if use_cc121 {
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 121,
                value: 0,
            }
        } else {
            MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            }
        };
        let release_at = base + 400_000_000;
        let routed = router.route(release, release_at);
        assert!(routed.delivered, "{release:?}");
        studio.apply_routed_midi(routed);
        let sink = test_hardware_take();
        if use_cc121 {
            for event in [
                MidiInputEvent::PitchBend {
                    channel: 2,
                    value: 8192,
                },
                MidiInputEvent::ControlChange {
                    channel: 2,
                    controller: 1,
                    value: 0,
                },
                MidiInputEvent::ChannelPressure {
                    channel: 2,
                    value: 0,
                },
                MidiInputEvent::Sustain {
                    channel: 2,
                    value: 0,
                },
                MidiInputEvent::ControlChange {
                    channel: 2,
                    controller: 11,
                    value: 127,
                },
                MidiInputEvent::ControlChange {
                    channel: 2,
                    controller: 74,
                    value: 64,
                },
                MidiInputEvent::ControlChange {
                    channel: 2,
                    controller: 121,
                    value: 0,
                },
            ] {
                assert!(
                    sink.iter().any(|(port, channel, sent)| {
                        port == "Out A" && *channel == 2 && *sent == event
                    }),
                    "missing original hardware reset {event:?}: {sink:?}"
                );
            }
            assert!(
                sink.iter().any(|(port, channel, event)| {
                    port == "Out B"
                        && *channel == 5
                        && *event
                            == MidiInputEvent::ControlChange {
                                channel: 5,
                                controller: 121,
                                value: 0,
                            }
                }),
                "current destination must also be reset: {sink:?}"
            );
        } else {
            assert_eq!(
                sink,
                vec![(
                    "Out A".to_owned(),
                    2,
                    MidiInputEvent::Sustain {
                        channel: 1,
                        value: 0,
                    }
                )],
                "saved pedal release must go only to its original output route"
            );
        }
        assert!(
            sink.iter()
                .all(|(port, channel, _)| { port != "Out A New" && *channel != 9 }),
            "rerouted track output must not receive saved release: {sink:?}"
        );
        assert!(
            !studio
                .midi_sustain_node
                .contains_key(&(Arc::from("Port A"), 1))
        );
        // Return to A and capture the performance that began before the
        // selection change.
        studio.selected_track = Some(1);
        studio.sync_live_midi();
        *studio.midi_live.sender.lock().unwrap() = Some(sender.clone());
        for channel in 1..16 {
            targets.lock().unwrap()[channel] = (node_a, 1);
        }
        studio.capture_recent_midi(base + 500_000_000);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let ClipKind::Midi(captured) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected captured A clip")
        };
        assert!(captured.notes.iter().any(|note| note.pitch == 60));
        let sustain = captured
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
            .expect("captured sustain lane");
        assert_eq!(
            ControllerTarget::Cc(64).to_raw(sustain.points.last().unwrap().value),
            0,
            "retrospective capture lost the release after selection changed (cc121={use_cc121})"
        );
    }
}

#[test]
fn ordinary_member_controllers_neutralize_new_owner_and_restore_returning_owner() {
    let mut fixture = member_router_fixture();
    let mut time = live_clock_ns();
    let first = fixture.port_a.route(
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 11,
            value: 0,
        },
        advance_router_time(&mut time),
    );
    assert!(first.delivered);
    let b_note = fixture.port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        advance_router_time(&mut time),
    );
    assert!(b_note.delivered);
    let b_off = fixture.port_b.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        advance_router_time(&mut time),
    );
    assert!(b_off.delivered);
    let a_note = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 90,
        },
        advance_router_time(&mut time),
    );
    assert!(a_note.delivered);
    let a_off = fixture.port_a.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 64,
        },
        advance_router_time(&mut time),
    );
    assert!(a_off.delivered);
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    let first_cc11_zero = log
        .iter()
        .position(|event| *event == (1, 0xB0, 11, 0))
        .expect("A controller-only CC11=0");
    let b_restore = log
        .iter()
        .enumerate()
        .skip(first_cc11_zero + 1)
        .find(|(_, event)| **event == (1, 0xB0, 11, 127))
        .map(|(index, _)| index)
        .expect("B fresh-owner CC11 neutralization");
    let b_note_at = log
        .iter()
        .enumerate()
        .skip(b_restore + 1)
        .find(|(_, event)| **event == (1, 0x90, 60, 100))
        .map(|(index, _)| index)
        .expect("B note");
    assert!(
        first_cc11_zero < b_restore && b_restore < b_note_at,
        "{log:?}"
    );
    let a_restore = log
        .iter()
        .enumerate()
        .skip(b_note_at + 1)
        .find(|(_, event)| **event == (1, 0xB0, 11, 0))
        .map(|(index, _)| index)
        .expect("returning A CC11 restoration");
    let a_note_at = log
        .iter()
        .enumerate()
        .skip(a_restore + 1)
        .find(|(_, event)| **event == (1, 0x90, 64, 90))
        .map(|(index, _)| index)
        .expect("A return note");
    assert!(b_note_at < a_restore && a_restore < a_note_at, "{log:?}");
}

#[test]
fn member_panic_resets_ordinary_controllers_and_forgets_owner_state() {
    let mut fixture = member_router_fixture();
    let mut time = live_clock_ns();
    let first = fixture.port_a.route(
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 11,
            value: 0,
        },
        advance_router_time(&mut time),
    );
    assert!(first.delivered);
    let panic = fixture.port_a.route(
        MidiInputEvent::AllNotesOff { channel: 1 },
        advance_router_time(&mut time),
    );
    assert!(panic.delivered);
    let b_note = fixture.port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        advance_router_time(&mut time),
    );
    assert!(b_note.delivered);
    let b_off = fixture.port_b.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        advance_router_time(&mut time),
    );
    assert!(b_off.delivered);
    let a_note = fixture.port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 90,
        },
        advance_router_time(&mut time),
    );
    assert!(a_note.delivered);
    let a_off = fixture.port_a.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 64,
        },
        advance_router_time(&mut time),
    );
    assert!(a_off.delivered);
    process_engine(&mut fixture.engine, time + 1_000_000);
    let log = fixture.messages.lock().unwrap().clone();
    let zero = log
        .iter()
        .position(|event| *event == (1, 0xB0, 11, 0))
        .expect("initial CC11=0");
    let panic_at = log
        .iter()
        .enumerate()
        .skip(zero + 1)
        .find(|(_, event)| **event == (1, 0xB0, 120, 0))
        .map(|(index, _)| index)
        .expect("channel panic");
    let reset_at = log
        .iter()
        .enumerate()
        .skip(panic_at + 1)
        .find(|(_, event)| **event == (1, 0xB0, 11, 127))
        .map(|(index, _)| index)
        .expect("panic ordinary controller reset");
    let b_note_at = log
        .iter()
        .enumerate()
        .skip(reset_at + 1)
        .find(|(_, event)| **event == (1, 0x90, 60, 100))
        .map(|(index, _)| index)
        .expect("B note");
    let a_note_at = log
        .iter()
        .enumerate()
        .skip(b_note_at + 1)
        .find(|(_, event)| **event == (1, 0x90, 64, 90))
        .map(|(index, _)| index)
        .expect("A return note");
    assert!(
        zero < panic_at && panic_at < reset_at && reset_at < b_note_at,
        "{log:?}"
    );
    assert!(
        !log[reset_at + 1..a_note_at].contains(&(1, 0xB0, 11, 0)),
        "panic must clear stale owner CC11 state: {log:?}"
    );
}

#[test]
fn sustained_post_release_member_expression_reaches_recording_capture_and_export() {
    let mut fixture = member_router_fixture();
    let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    fixture.studio.midi_take = Some(take);
    let base = live_clock_ns();
    let frame_ns = |frame: u64| base + (u128::from(frame) * 1_000_000_000 / 48_000) as u64;
    let events = [
        (
            0u64,
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
        ),
        (
            6_000,
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
        ),
        (
            12_000,
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 12_288,
            },
        ),
        (
            24_000,
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
        ),
        (
            36_000,
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 10_000,
            },
        ),
        (
            42_000,
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 100,
            },
        ),
        (
            45_000,
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 80,
            },
        ),
        (
            60_000,
            MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            },
        ),
    ];
    for (frame, event) in events {
        let routed = fixture.port_a.route(event, frame_ns(frame));
        assert!(routed.delivered, "{event:?}");
        fixture.studio.playhead_frame = frame;
        fixture.studio.apply_routed_midi(routed);
    }
    fixture.studio.playhead_frame = 60_000;
    // This fixture has no running audio thread. Decide delivery before
    // Stop, as the real callback does. Stalls are covered separately.
    process_engine(&mut fixture.engine, base + 5_000_000_000);
    fixture.studio.finish_midi_take();
    assert!(fixture.studio.error.is_none(), "{:?}", fixture.studio.error);
    let recorded = match &fixture.studio.project.tracks[0].clips[0].kind {
        ClipKind::Midi(midi) => midi.clone(),
        _ => panic!("recorded MIDI clip"),
    };
    let recorded_note = recorded.notes.iter().find(|note| note.pitch == 60).unwrap();
    assert_eq!(
        recorded_note.duration.ticks(),
        960,
        "post-release expression must not extend the key gate"
    );
    let note_pitch = recorded_note
        .expression
        .as_ref()
        .expect("recorded member expression")
        .events(recorded_note.duration.ticks())
        .into_iter()
        .filter_map(|(_, kind)| match kind {
            daw_core::model::NoteExpressionKind::Pitch(value) => Some(value),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(note_pitch.contains(&12_288));
    assert!(!note_pitch.contains(&10_000));

    let mut capture = Studio::with_sample_rate(48_000);
    capture.project = Project::new("Sustained capture", Tempo::from_bpm(120.0).unwrap());
    capture
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    capture.selected_track = Some(1);
    capture.midi_mpe_recording = true;
    capture.next_id = 10;
    capture.midi_live = fixture.studio.midi_live.clone();
    capture.capture_recent_midi(base + (72_000u64 * 1_000_000_000 / 48_000));
    assert!(capture.error.is_none(), "{:?}", capture.error);
    let captured = match &capture.project.tracks[0].clips[0].kind {
        ClipKind::Midi(midi) => midi.clone(),
        _ => panic!("captured MIDI clip"),
    };
    let captured_note = captured.notes.iter().find(|note| note.pitch == 60).unwrap();
    assert_eq!(captured_note.duration.ticks(), 960);
    let pitch_values = |clip: &MidiClip| {
        clip.notes
            .iter()
            .filter_map(|note| note.expression.as_ref())
            .flat_map(|expression| expression.events(960))
            .filter_map(|(_, kind)| match kind {
                daw_core::model::NoteExpressionKind::Pitch(value) => Some(value),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(pitch_values(&captured), pitch_values(&recorded));

    let value_at = |clip: &MidiClip, target: ControllerTarget, tick: i64| -> Option<u16> {
        let events = daw_core::clip_controller_events(&clip.controllers, 2400, false);
        events
            .into_iter()
            .rfind(|event| event.target == target && event.tick <= tick)
            .map(|event| event.raw)
    };
    for (tick, target, expected) in [
        (1440, ControllerTarget::PitchBend, 10_000u16),
        (1680, ControllerTarget::Cc(74), 100),
        (1800, ControllerTarget::ChannelPressure, 80),
        (2399, ControllerTarget::Cc(64), 127),
    ] {
        assert_eq!(
            value_at(&recorded, target, tick),
            Some(expected),
            "recorded trajectory at {tick} for {target:?}"
        );
        assert_eq!(
            value_at(&captured, target, tick),
            Some(expected),
            "captured trajectory at {tick} for {target:?}"
        );
    }
    for clip in [&recorded, &captured] {
        let sustain = clip
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
            .expect("recorded sustain lane");
        assert_eq!(
            sustain
                .points
                .last()
                .map(|point| ControllerTarget::Cc(64).to_raw(point.value)),
            Some(0),
            "sustain release point at the clip tail"
        );
    }

    let log = fixture.messages.lock().unwrap().clone();
    let note_off = log
        .iter()
        .position(|event| *event == (1, 0x80, 60, 0))
        .expect("monitored NoteOff");
    for wanted in [
        (1u8, 0xE0u8, 16u8, 78u8),
        (1, 0xB0, 74, 100),
        (1, 0xD0, 80, 0),
        (1, 0xB0, 64, 0),
    ] {
        assert!(
            log.iter()
                .enumerate()
                .skip(note_off + 1)
                .any(|(_, event)| *event == wanted),
            "monitor missed {wanted:?} after NoteOff: {log:?}"
        );
    }

    fixture.studio.selected_track = Some(1);
    let (bytes, _) = fixture.studio.midi_export_bytes(true).unwrap();
    let imported = daw_core::import_midi(&bytes).unwrap();
    let track = imported
        .tracks
        .iter()
        .find(|track| track.channel == 1)
        .expect("exported member channel 1");
    let exported = &track.clip;
    let exported_note = exported.notes.iter().find(|note| note.pitch == 60).unwrap();
    assert_eq!(exported_note.duration.ticks(), 960);
    for (tick, target, expected) in [
        (1440, ControllerTarget::PitchBend, 10_000u16),
        (1680, ControllerTarget::Cc(74), 100),
        (1800, ControllerTarget::ChannelPressure, 80),
    ] {
        assert_eq!(
            value_at(exported, target, tick),
            Some(expected),
            "exported trajectory at {tick} for {target:?}"
        );
    }
}

#[test]
fn router_master_panic_silences_sustained_syn1_through_split_channel_panic() {
    let native = daw_engine::NativeKind::Poly;
    let mut values = native.presets()[0].values.to_vec();
    values[3] = 0.0; // Poly mode.
    values[15] = 0.0; // Fast amp attack.
    values[17] = 1.0; // Full amp sustain.
    values[18] = 0.08; // Short release after panic.
    values[13] = 1.0;
    values[14] = 0.08;
    let store = daw_engine::NativeParamStore::new(&values);
    let instrument = daw_engine::build_native_instrument(native, 48_000, store);
    let node = 10;
    let mut builder = GraphBuilder::new(48_000);
    let mut spec = NodeSpec::midi(node);
    spec.source = Source::SoundFont { instrument };
    builder.add_node(spec).add_node(NodeSpec::master(9));
    builder.route(node, 9, 1.0);
    let (mut controller, mut engine) = daw_engine::create_engine(builder.build().unwrap());
    controller
        .immediate(EngineCommand::SetMonitoring(true))
        .unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("SYN-1 router panic", Tempo::default());
    studio
        .project
        .tracks
        .push(Track::new(1, "SYN-1", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.midi_mpe_recording = true;
    studio.sync_live_midi();
    *studio.midi_live.sender.lock().unwrap() = Some(controller.live_midi_sender());
    let mut router = LiveMidiRouter::with_port(
        studio.midi_live.clone(),
        "Port A".into(),
        table(&[(0, node, 1)]),
        Arc::new(AtomicBool::new(true)),
    );
    let mut now = live_clock_ns();
    let mut render = |engine: &mut daw_engine::RenderEngine, blocks: usize| -> f32 {
        let mut peak = 0.0_f32;
        let mut block = [0.0_f32; 512];
        for _ in 0..blocks {
            now = now.saturating_add(2_000_000);
            engine.process_interleaved_at(&mut block, 2, now);
            peak = peak.max(
                block
                    .iter()
                    .fold(0.0_f32, |acc, value| acc.max(value.abs())),
            );
        }
        peak
    };
    let on = router.route(
        MidiInputEvent::NoteOn {
            channel: 0,
            note: 48,
            velocity: 100,
        },
        live_clock_ns(),
    );
    assert!(on.delivered);
    assert!(render(&mut engine, 6) > 0.0001, "SYN-1 note must sound");
    let sustain = router.route(
        MidiInputEvent::Sustain {
            channel: 0,
            value: 127,
        },
        live_clock_ns(),
    );
    assert!(sustain.delivered);
    assert!(render(&mut engine, 2) >= 0.0);
    let off = router.route(
        MidiInputEvent::NoteOff {
            channel: 0,
            note: 48,
        },
        live_clock_ns(),
    );
    assert!(off.delivered);
    let mut sustained = 0.0_f32;
    for _ in 0..20 {
        sustained = sustained.max(render(&mut engine, 1));
    }
    assert!(
        sustained > 0.0001,
        "pedal-held SYN-1 voice must still sound after NoteOff"
    );
    let panic = router.route(MidiInputEvent::AllNotesOff { channel: 0 }, live_clock_ns());
    assert!(panic.delivered);
    let mut silenced = false;
    for _ in 0..400 {
        if render(&mut engine, 1) < 0.000001 {
            silenced = true;
            break;
        }
    }
    assert!(
        silenced,
        "router master panic must release SYN-1's sustained master voice"
    );
}
