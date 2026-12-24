// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
#[test]
fn decodes_cc64_and_14_bit_pitch_bend_on_the_input_channel() {
    assert_eq!(
        decode_midi_message(&[0xb5, 64, 127]),
        Some(MidiInputEvent::Sustain {
            channel: 5,
            value: 127
        })
    );
    assert_eq!(
        decode_midi_message(&[0xb5, 64, 0]),
        Some(MidiInputEvent::Sustain {
            channel: 5,
            value: 0
        })
    );
    assert_eq!(
        decode_midi_message(&[0xe5, 1, 65]),
        Some(MidiInputEvent::PitchBend {
            channel: 5,
            value: 8321
        })
    );
    assert_eq!(decode_midi_message(&[0xe5, 128, 65]), None);
}

#[test]
fn mpe_lower_zone_accepts_member_channels_through_a_master_channel_filter() {
    let mut studio = Studio::with_sample_rate(48_000);
    let track_id = studio.selected_track.unwrap();
    let track = studio.project.track_mut(track_id).unwrap();
    track.midi_input = Some(daw_core::midi_map::TrackMidiInput {
        port: Some("Port".into()),
        channel: Some(0),
    });
    studio.midi_ports.insert(
        "Port".into(),
        MidiPortSetting {
            track: true,
            ..Default::default()
        },
    );
    let targets = Arc::new(std::sync::Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
    studio
        .midi_port_targets
        .insert("Port".into(), Arc::clone(&targets));
    let node = Studio::track_midi_node(track_id).unwrap();
    studio.midi_mpe_recording = false;
    studio.sync_live_midi();
    assert_eq!(targets.lock().unwrap()[1].0, NO_MIDI_NODE);
    studio.midi_mpe_recording = true;
    studio.sync_live_midi();
    let table = targets.lock().unwrap();
    assert_eq!(table[0].0, node);
    for channel in 1..16 {
        assert_eq!(table[channel].0, node, "member channel {channel}");
    }
}

#[test]
fn active_midi_take_records_member_expression_through_routed_input() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Take", Tempo::default());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.next_id = 10;
    studio.midi_mpe_recording = true;
    let node = Studio::track_midi_node(1).unwrap();
    let routed = |event| RoutedMidi {
        port: Arc::from("Test"),
        event,
        time_ns: 0,
        node: Some(node),
        delivered: true,
        retrigger_release: None,
        delivery_id: 0,
    };
    // Pre-record live snapshots now come through the persistent route/
    // port/channel store rather than direct array writes.
    studio.apply_routed_midi(routed(MidiInputEvent::PitchBend {
        channel: 1,
        value: 9_000,
    }));
    studio.apply_routed_midi(routed(MidiInputEvent::ChannelPressure {
        channel: 1,
        value: 20,
    }));
    studio.apply_routed_midi(routed(MidiInputEvent::ControlChange {
        channel: 1,
        controller: 74,
        value: 70,
    }));
    let take = studio.initial_midi_take(1, 0, None);
    studio.midi_take = Some(take);
    studio.playhead_frame = 0;
    studio.apply_routed_midi(routed(MidiInputEvent::NoteOn {
        channel: 1,
        note: 60,
        velocity: 90,
    }));
    studio.playhead_frame = 12_000;
    studio.apply_routed_midi(routed(MidiInputEvent::ControlChange {
        channel: 1,
        controller: 74,
        value: 100,
    }));
    studio.apply_routed_midi(routed(MidiInputEvent::PolyPressure {
        channel: 1,
        note: 60,
        value: 55,
    }));
    // A filtered/remote event that was not delivered to the track must
    // not change the live snapshot or the active take.
    studio.apply_routed_midi(RoutedMidi {
        port: Arc::from("Filtered"),
        event: MidiInputEvent::PitchBend {
            channel: 1,
            value: 12_288,
        },
        time_ns: 0,
        node: None,
        delivered: false,
        retrigger_release: None,
        delivery_id: 0,
    });
    studio.apply_routed_midi(RoutedMidi {
        port: Arc::from("Filtered"),
        event: MidiInputEvent::ControlChange {
            channel: 1,
            controller: 74,
            value: 20,
        },
        time_ns: 0,
        node: None,
        delivered: false,
        retrigger_release: None,
        delivery_id: 0,
    });
    studio.apply_routed_midi(RoutedMidi {
        port: Arc::from("Filtered"),
        event: MidiInputEvent::ChannelPressure {
            channel: 1,
            value: 90,
        },
        time_ns: 0,
        node: None,
        delivered: false,
        retrigger_release: None,
        delivery_id: 0,
    });
    assert_eq!(studio.midi_mpe_pitch[1], 9000);
    assert_eq!(studio.midi_mpe_timbre[1], 100);
    assert_eq!(studio.midi_mpe_pressure[1], 20);
    studio.playhead_frame = 24_000;
    studio.apply_routed_midi(routed(MidiInputEvent::NoteOff {
        channel: 1,
        note: 60,
    }));
    studio.finish_midi_take();
    let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
        panic!("expected a MIDI clip")
    };
    let expression = midi.notes[0].expression.as_ref().unwrap();
    assert_eq!(expression.channel, Some(1));
    assert_eq!(
        expression
            .pitch
            .iter()
            .map(|point| point.value)
            .collect::<Vec<_>>(),
        [9000]
    );
    assert_eq!(expression.pressure.last().unwrap().value, 55);
    assert_eq!(expression.timbre.last().unwrap().value, 100);
}

#[test]
fn live_expression_snapshots_reset_on_disconnect_and_route_change() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Routes", Tempo::default());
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
    let node_a = Studio::track_midi_node(1).unwrap();
    let node_b = Studio::track_midi_node(2).unwrap();
    let delivered = |port: &str, node: u32, event| RoutedMidi {
        port: Arc::from(port),
        event,
        time_ns: 0,
        node: Some(node),
        delivered: true,
        retrigger_release: None,
        delivery_id: 0,
    };
    studio.apply_routed_midi(delivered(
        "Port A",
        node_a,
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 12_288,
        },
    ));
    studio.apply_routed_midi(delivered(
        "Port A",
        node_a,
        MidiInputEvent::ChannelPressure {
            channel: 1,
            value: 80,
        },
    ));
    studio.apply_routed_midi(delivered(
        "Port A",
        node_a,
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 74,
            value: 110,
        },
    ));
    assert_eq!(studio.midi_mpe_pitch[1], 12_288);
    assert_eq!(studio.midi_mpe_pressure[1], 80);
    assert_eq!(studio.midi_mpe_timbre[1], 110);

    // A different route must start from neutral expression state, not A's.
    studio.apply_routed_midi(delivered(
        "Port B",
        node_b,
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 74,
            value: 90,
        },
    ));
    assert_eq!(studio.midi_mpe_pitch[1], 8192);
    assert_eq!(studio.midi_mpe_pressure[1], 0);
    assert_eq!(studio.midi_mpe_timbre[1], 90);

    studio.apply_routed_midi(delivered(
        "Port B",
        node_b,
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 12_288,
        },
    ));
    studio.apply_routed_midi(delivered(
        "Port B",
        node_b,
        MidiInputEvent::ChannelPressure {
            channel: 1,
            value: 70,
        },
    ));
    studio.midi_disconnect_port("Port B", true);
    assert_eq!(studio.midi_mpe_pitch[1], 8192);
    assert_eq!(studio.midi_mpe_pressure[1], 0);
    assert_eq!(studio.midi_mpe_timbre[1], 64);

    studio.selected_track = Some(1);
    studio.sync_live_midi();
    studio.apply_routed_midi(delivered(
        "Port A",
        node_a,
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 12_288,
        },
    ));
    assert_eq!(studio.midi_mpe_pitch[1], 12_288);
    studio.selected_track = Some(2);
    studio.sync_live_midi();
    assert_eq!(
        studio.midi_mpe_pitch[1], 8192,
        "selected-track route change must clear stale expression snapshots"
    );
    assert_eq!(studio.midi_mpe_pressure[1], 0);
    assert_eq!(studio.midi_mpe_timbre[1], 64);
}

#[test]
fn active_midi_take_separates_expression_by_input_port() {
    for session in [false, true] {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Ports", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        studio.view = if session {
            View::Session
        } else {
            View::Arrangement
        };
        if session {
            studio.session_record_target = Some(SessionRecordTarget {
                track: 1,
                scene: 1,
                overdub: None,
                bars: None,
            });
        }
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        studio.midi_take = Some(take);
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
        studio.playhead_frame = 0;
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 10_000,
            },
        ));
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
            "Port A",
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
        ));
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 12_288,
            },
        ));
        studio.playhead_frame = 24_000;
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
        ));
        studio.playhead_frame = 48_000;
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 64,
            },
        ));
        let (_, clip, _) = studio.midi_take.take().unwrap().finish(48_000);
        let first = clip.notes.iter().find(|note| note.velocity == 90).unwrap();
        let second = clip.notes.iter().find(|note| note.velocity == 100).unwrap();
        let a = first.expression.as_ref().unwrap();
        let b = second.expression.as_ref().unwrap();
        assert_eq!(
            a.pitch[0].value, 10_000,
            "same-port pre-note gesture must be preserved (session={session})"
        );
        assert_eq!(
            b.pitch[0].value, 8192,
            "new port must not inherit the previous port's bend (session={session})"
        );
        assert_eq!(b.pressure[0].value, 0);
        assert_eq!(b.timbre[0].value, 64);
    }
}

#[test]
fn delivered_cc121_resets_routed_recording_expression() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Reset", Tempo::default());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.midi_mpe_recording = true;
    studio.next_id = 10;
    let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    studio.midi_take = Some(take);
    let node = Studio::track_midi_node(1).unwrap();
    let routed = |event| RoutedMidi {
        port: Arc::from("Port A"),
        event,
        time_ns: 0,
        node: Some(node),
        delivered: true,
        retrigger_release: None,
        delivery_id: 0,
    };
    studio.playhead_frame = 0;
    studio.apply_routed_midi(routed(MidiInputEvent::PitchBend {
        channel: 1,
        value: 12_288,
    }));
    studio.apply_routed_midi(routed(MidiInputEvent::ChannelPressure {
        channel: 1,
        value: 80,
    }));
    studio.apply_routed_midi(routed(MidiInputEvent::ControlChange {
        channel: 1,
        controller: 74,
        value: 110,
    }));
    studio.apply_routed_midi(routed(MidiInputEvent::NoteOn {
        channel: 1,
        note: 60,
        velocity: 90,
    }));
    studio.playhead_frame = 12_000;
    studio.apply_routed_midi(routed(MidiInputEvent::ControlChange {
        channel: 1,
        controller: 121,
        value: 0,
    }));
    assert_eq!(studio.midi_mpe_pitch[1], 8192);
    assert_eq!(studio.midi_mpe_pressure[1], 0);
    assert_eq!(studio.midi_mpe_timbre[1], 64);
    studio.playhead_frame = 24_000;
    studio.apply_routed_midi(routed(MidiInputEvent::NoteOn {
        channel: 1,
        note: 64,
        velocity: 100,
    }));
    studio.playhead_frame = 48_000;
    studio.apply_routed_midi(routed(MidiInputEvent::NoteOff {
        channel: 1,
        note: 60,
    }));
    studio.apply_routed_midi(routed(MidiInputEvent::NoteOff {
        channel: 1,
        note: 64,
    }));
    let (_, clip, _) = studio.midi_take.take().unwrap().finish(48_000);
    let first = clip.notes.iter().find(|note| note.pitch == 60).unwrap();
    let second = clip.notes.iter().find(|note| note.pitch == 64).unwrap();
    let a = first.expression.as_ref().unwrap();
    let b = second.expression.as_ref().unwrap();
    assert_eq!(
        a.pitch.last().unwrap().value,
        8192,
        "held note must record the CC121 reset to neutral pitch"
    );
    assert_eq!(a.pressure.last().unwrap().value, 0);
    assert_eq!(a.timbre.last().unwrap().value, 64);
    assert_eq!(b.pitch[0].value, 8192);
    assert_eq!(b.pressure[0].value, 0);
    assert_eq!(b.timbre[0].value, 64);
    use daw_core::model::NoteExpressionKind;
    let events = a.events(first.duration.ticks());
    let pitch: Vec<u16> = events
        .iter()
        .filter_map(|(_, kind)| match kind {
            NoteExpressionKind::Pitch(value) => Some(*value),
            _ => None,
        })
        .collect();
    assert!(pitch.contains(&12_288));
    let reset = pitch
        .iter()
        .position(|value| *value == 8192)
        .expect("neutral pitch after reset");
    assert!(
        pitch[..reset].iter().all(|value| *value == 12_288),
        "pitch ramped before CC121: {pitch:?}"
    );
    assert!(pitch[reset..].iter().all(|value| *value == 8192));
    let pressure: Vec<u8> = events
        .iter()
        .filter_map(|(_, kind)| match kind {
            NoteExpressionKind::Pressure(value) => Some(*value),
            _ => None,
        })
        .collect();
    let reset = pressure
        .iter()
        .position(|value| *value == 0)
        .expect("neutral pressure after reset");
    assert!(
        pressure[..reset].iter().all(|value| *value == 80),
        "pressure ramped before CC121: {pressure:?}"
    );
    assert!(pressure[reset..].iter().all(|value| *value == 0));
    let timbre: Vec<u8> = events
        .iter()
        .filter_map(|(_, kind)| match kind {
            NoteExpressionKind::Timbre(value) => Some(*value),
            _ => None,
        })
        .collect();
    let reset = timbre
        .iter()
        .position(|value| *value == 64)
        .expect("neutral timbre after reset");
    assert!(
        timbre[..reset].iter().all(|value| *value == 110),
        "timbre ramped before CC121: {timbre:?}"
    );
    assert!(timbre[reset..].iter().all(|value| *value == 64));
}

#[test]
fn interleaved_input_ports_keep_held_member_notes_isolated() {
    for session in [false, true] {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Ports", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        studio.view = if session {
            View::Session
        } else {
            View::Arrangement
        };
        if session {
            studio.session_record_target = Some(SessionRecordTarget {
                track: 1,
                scene: 1,
                overdub: None,
                bars: None,
            });
        }
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        studio.midi_take = Some(take);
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
        studio.playhead_frame = 0;
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
        ));
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
        ));
        studio.playhead_frame = 12_000;
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 12_288,
            },
        ));
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 70,
            },
        ));
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 110,
            },
        ));
        studio.playhead_frame = 18_000;
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 121,
                value: 0,
            },
        ));
        studio.playhead_frame = 24_000;
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 9_000,
            },
        ));
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 80,
            },
        ));
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 120,
            },
        ));
        studio.playhead_frame = 36_000;
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 7_000,
            },
        ));
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 13_000,
            },
        ));
        studio.playhead_frame = 48_000;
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
        let (_, clip, _) = studio.midi_take.take().unwrap().finish(48_000);
        let first = clip.notes.iter().find(|note| note.velocity == 90).unwrap();
        let second = clip.notes.iter().find(|note| note.velocity == 100).unwrap();
        let a = first.expression.as_ref().unwrap();
        let b = second.expression.as_ref().unwrap();
        let pitch_values = |expression: &daw_core::model::NoteExpression| {
            use daw_core::model::NoteExpressionKind;
            expression
                .events(480_000)
                .into_iter()
                .filter_map(|(_, kind)| match kind {
                    NoteExpressionKind::Pitch(value) => Some(value),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let a_values = pitch_values(a);
        let b_values = pitch_values(b);
        assert!(
            a_values.contains(&9_000) && a_values.contains(&13_000),
            "A gestures missing (session={session}): {a_values:?}"
        );
        assert!(
            !a_values.contains(&12_288) && !a_values.contains(&7_000),
            "B gestures leaked into A (session={session}): {a_values:?}"
        );
        assert!(!a_values.contains(&7_000));
        assert!(
            b_values.contains(&12_288) && b_values.contains(&7_000),
            "B gestures missing (session={session}): {b_values:?}"
        );
        assert!(
            !b_values.contains(&9_000) && !b_values.contains(&13_000),
            "A gestures leaked into B (session={session}): {b_values:?}"
        );
        assert_eq!(
            a.pressure.last().unwrap().value,
            80,
            "A pressure isolated (session={session})"
        );
        assert_eq!(
            b.pressure.last().unwrap().value,
            0,
            "B reset isolated (session={session})"
        );
        assert_eq!(a.timbre.last().unwrap().value, 120);
        assert_eq!(b.timbre.last().unwrap().value, 64);
    }
}

#[test]
fn retrospective_capture_isolates_interleaved_input_ports() {
    use daw_core::model::NoteExpressionKind;
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Ports", Tempo::from_bpm(120.0).unwrap());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.midi_mpe_recording = true;
    studio.next_id = 10;
    studio.sync_live_midi();
    let targets = Arc::clone(&studio.midi_live.targets);
    let router = |port: &str| {
        LiveMidiRouter::with_port(
            studio.midi_live.clone(),
            Arc::from(port),
            Arc::clone(&targets),
            Arc::new(std::sync::atomic::AtomicBool::new(true)),
        )
    };
    let mut a = router("Port A");
    let mut b = router("Port B");
    a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        0,
    );
    b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        },
        0,
    );
    for event in [
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 12_288,
        },
        MidiInputEvent::ChannelPressure {
            channel: 1,
            value: 70,
        },
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 74,
            value: 110,
        },
    ] {
        b.route(event, 120_000_000);
    }
    b.route(
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 121,
            value: 0,
        },
        180_000_000,
    );
    for event in [
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 9_000,
        },
        MidiInputEvent::ChannelPressure {
            channel: 1,
            value: 80,
        },
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 74,
            value: 120,
        },
    ] {
        a.route(event, 240_000_000);
    }
    b.route(
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 7_000,
        },
        300_000_000,
    );
    a.route(
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 13_000,
        },
        300_000_000,
    );
    a.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        420_000_000,
    );
    b.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 64,
        },
        420_000_000,
    );
    studio.capture_recent_midi(600_000_000);
    let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
        panic!("expected a MIDI clip")
    };
    let first = midi.notes.iter().find(|note| note.velocity == 90).unwrap();
    let second = midi.notes.iter().find(|note| note.velocity == 100).unwrap();
    let a_expr = first.expression.as_ref().unwrap();
    let b_expr = second.expression.as_ref().unwrap();
    let values = |expression: &daw_core::model::NoteExpression| {
        expression
            .events(first.duration.ticks())
            .into_iter()
            .filter_map(|(_, kind)| match kind {
                NoteExpressionKind::Pitch(value) => Some(value),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let a_values = values(a_expr);
    let b_values = values(b_expr);
    assert!(
        a_values.contains(&9_000) && a_values.contains(&13_000),
        "A capture missing: {a_values:?}"
    );
    assert!(
        !a_values.contains(&12_288) && !a_values.contains(&7_000),
        "B leaked into A: {a_values:?}"
    );
    assert!(
        b_values.contains(&12_288) && b_values.contains(&7_000),
        "B capture missing: {b_values:?}"
    );
    assert!(
        !b_values.contains(&9_000) && !b_values.contains(&13_000),
        "A leaked into B: {b_values:?}"
    );
    assert_eq!(a_expr.pressure.last().unwrap().value, 80);
    assert_eq!(b_expr.pressure.last().unwrap().value, 0);
    assert_eq!(a_expr.timbre.last().unwrap().value, 120);
    assert_eq!(b_expr.timbre.last().unwrap().value, 64);
}

#[test]
fn interleaved_identical_pitch_ports_stay_independent_in_active_takes() {
    for session in [false, true] {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Ports", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        studio.view = if session {
            View::Session
        } else {
            View::Arrangement
        };
        if session {
            studio.session_record_target = Some(SessionRecordTarget {
                track: 1,
                scene: 1,
                overdub: None,
                bars: None,
            });
        }
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        studio.midi_take = Some(take);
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
        studio.playhead_frame = 0;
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
                note: 60,
                velocity: 100,
            },
        ));
        studio.playhead_frame = 18_000;
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::PolyPressure {
                channel: 1,
                note: 60,
                value: 40,
            },
        ));
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::PolyPressure {
                channel: 1,
                note: 60,
                value: 90,
            },
        ));
        studio.playhead_frame = 24_000;
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 121,
                value: 0,
            },
        ));
        studio.playhead_frame = 30_000;
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::PolyPressure {
                channel: 1,
                note: 60,
                value: 30,
            },
        ));
        studio.playhead_frame = 36_000;
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
        ));
        studio.playhead_frame = 48_000;
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
        ));
        let (_, clip, _) = studio.midi_take.take().unwrap().finish(48_000);
        let a = clip
            .notes
            .iter()
            .find(|note| note.velocity == 90)
            .expect("port A note survived (session={session})");
        let b = clip
            .notes
            .iter()
            .find(|note| note.velocity == 100)
            .expect("port B note survived (session={session})");
        assert_eq!((a.pitch, b.pitch), (60, 60));
        let ae = a.expression.as_ref().unwrap();
        let be = b.expression.as_ref().unwrap();
        assert_eq!(
            ae.channel,
            Some(1),
            "first port owns member channel 1 (session={session})"
        );
        assert_eq!(
            be.channel,
            Some(2),
            "second simultaneous port gets a distinct member channel (session={session})"
        );
        assert!(ae.pressure.iter().any(|point| point.value == 40));
        assert!(ae.pressure.iter().any(|point| point.value == 0));
        assert!(ae.pressure.iter().any(|point| point.value == 30));
        assert!(be.pressure.iter().any(|point| point.value == 90));
        assert!(!be.pressure.iter().any(|point| point.value == 40));
        assert!(!ae.pressure.iter().any(|point| point.value == 90));
        assert!(b.start.ticks() > a.start.ticks());
    }
}

#[test]
fn retrospective_capture_isolates_identical_pitch_ports() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Ports", Tempo::from_bpm(120.0).unwrap());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.midi_mpe_recording = true;
    studio.next_id = 10;
    studio.sync_live_midi();
    let targets = Arc::clone(&studio.midi_live.targets);
    let router = |port: &str| {
        LiveMidiRouter::with_port(
            studio.midi_live.clone(),
            Arc::from(port),
            Arc::clone(&targets),
            Arc::new(std::sync::atomic::AtomicBool::new(true)),
        )
    };
    let mut a = router("Port A");
    let mut b = router("Port B");
    a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        0,
    );
    b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        },
        0,
    );
    a.route(
        MidiInputEvent::PolyPressure {
            channel: 1,
            note: 60,
            value: 40,
        },
        100_000_000,
    );
    b.route(
        MidiInputEvent::PolyPressure {
            channel: 1,
            note: 60,
            value: 90,
        },
        150_000_000,
    );
    a.route(
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 121,
            value: 0,
        },
        200_000_000,
    );
    a.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        300_000_000,
    );
    b.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        400_000_000,
    );
    studio.capture_recent_midi(500_000_000);
    let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
        panic!("expected a MIDI clip")
    };
    assert_eq!(
        midi.notes.len(),
        2,
        "both identical-pitch notes survive capture"
    );
    let a_note = midi.notes.iter().find(|note| note.velocity == 90).unwrap();
    let b_note = midi.notes.iter().find(|note| note.velocity == 100).unwrap();
    let ae = a_note.expression.as_ref().unwrap();
    let be = b_note.expression.as_ref().unwrap();
    assert_eq!(ae.channel, Some(1));
    assert_eq!(be.channel, Some(2));
    assert!(ae.pressure.iter().any(|point| point.value == 40));
    assert!(ae.pressure.iter().any(|point| point.value == 0));
    assert!(be.pressure.iter().any(|point| point.value == 90));
    assert!(!be.pressure.iter().any(|point| point.value == 40));
    assert!(a_note.duration.ticks() < b_note.duration.ticks());
}

#[test]
fn interleaved_port_clip_exports_and_schedules_independent_member_channels() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Ports", Tempo::from_bpm(120.0).unwrap());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.midi_mpe_recording = true;
    studio.next_id = 10;
    studio.view = View::Arrangement;
    let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    studio.midi_take = Some(take);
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
    studio.playhead_frame = 0;
    studio.apply_routed_midi(routed(
        "Port A",
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
    ));
    studio.apply_routed_midi(routed(
        "Port B",
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        },
    ));
    studio.playhead_frame = 12_000;
    studio.apply_routed_midi(routed(
        "Port B",
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 12_288,
        },
    ));
    studio.playhead_frame = 24_000;
    studio.apply_routed_midi(routed(
        "Port A",
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 9_000,
        },
    ));
    studio.playhead_frame = 36_000;
    studio.apply_routed_midi(routed(
        "Port B",
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 7_000,
        },
    ));
    studio.apply_routed_midi(routed(
        "Port A",
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 13_000,
        },
    ));
    studio.playhead_frame = 48_000;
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
    let (_, clip, duration) = studio.midi_take.take().unwrap().finish(48_000);
    let a = clip.notes.iter().find(|note| note.pitch == 60).unwrap();
    let b = clip.notes.iter().find(|note| note.pitch == 64).unwrap();
    let ae = a.expression.as_ref().unwrap();
    let be = b.expression.as_ref().unwrap();
    assert_eq!(ae.channel, Some(1));
    assert_eq!(be.channel, Some(2));
    let clip_id = 100;
    studio.selected_clip = Some(clip_id);
    studio.project.tracks[0].clips.push(Clip {
        id: clip_id,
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
    let events = studio.compiled_midi_events();
    let live = |channel: u8, want: daw_engine::live_plugin::LiveMidiMessage| {
        events.iter().any(|(_, command)| {
            matches!(
                command,
                daw_engine::EngineCommand::LiveMidi { channel: ch, message, .. }
                    if *ch == channel && *message == want
            )
        })
    };
    assert!(live(
        1,
        daw_engine::live_plugin::LiveMidiMessage::PitchBend(13_000)
    ));
    assert!(live(
        2,
        daw_engine::live_plugin::LiveMidiMessage::PitchBend(7_000)
    ));
    assert!(!live(
        1,
        daw_engine::live_plugin::LiveMidiMessage::PitchBend(7_000)
    ));
    assert!(!live(
        2,
        daw_engine::live_plugin::LiveMidiMessage::PitchBend(13_000)
    ));
    assert!(live(
        1,
        daw_engine::live_plugin::LiveMidiMessage::NoteOn(60, 90)
    ));
    assert!(live(
        2,
        daw_engine::live_plugin::LiveMidiMessage::NoteOn(64, 100)
    ));
    let (bytes, _) = studio.midi_export_bytes(false).unwrap();
    let exported = daw_core::import_midi(&bytes).unwrap();
    let track1 = exported
        .tracks
        .iter()
        .find(|track| track.channel == 1)
        .expect("channel 1 track");
    let track2 = exported
        .tracks
        .iter()
        .find(|track| track.channel == 2)
        .expect("channel 2 track");
    let values = |track: &daw_core::midi_file::ImportedMidiTrack| {
        track
            .clip
            .notes
            .iter()
            .filter_map(|note| note.expression.as_ref())
            .flat_map(|expression| expression.pitch.iter().map(|point| point.value))
            .collect::<Vec<_>>()
    };
    assert!(values(track1).contains(&13_000));
    assert!(!values(track1).contains(&7_000));
    assert!(values(track2).contains(&7_000));
    assert!(!values(track2).contains(&13_000));
}

#[test]
fn initial_member_snapshot_survives_another_port_playing_first() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Snapshots", Tempo::default());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.midi_mpe_recording = true;
    studio.next_id = 10;
    let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    take.mpe_pitch[1] = 13_000;
    take.mpe_pressure[1] = 80;
    take.mpe_timbre[1] = 100;
    let port_a: Arc<str> = Arc::from("Port A");
    take.mpe_port.fill(Some(Arc::clone(&port_a)));
    studio.midi_take = Some(take);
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
    studio.playhead_frame = 0;
    studio.apply_routed_midi(routed(
        "Port B",
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        },
    ));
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
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 64,
        },
    ));
    studio.apply_routed_midi(routed(
        "Port A",
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
    ));
    let (_, clip, _) = studio.midi_take.take().unwrap().finish(12_000);
    let a = clip.notes.iter().find(|note| note.pitch == 60).unwrap();
    let b = clip.notes.iter().find(|note| note.pitch == 64).unwrap();
    let a = a.expression.as_ref().unwrap();
    let b = b.expression.as_ref().unwrap();
    assert_eq!(
        (a.pitch[0].value, a.pressure[0].value, a.timbre[0].value),
        (13_000, 80, 100),
        "Port A's initial non-neutral snapshot survived Port B playing first"
    );
    assert_eq!(
        (b.pitch[0].value, b.pressure[0].value, b.timbre[0].value),
        (8192, 0, 64),
        "Port B must start from neutral expression"
    );
}

#[test]
fn master_channel_cc121_resets_poly_pressure_without_touching_members() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Master reset", Tempo::default());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.midi_mpe_recording = true;
    studio.next_id = 10;
    let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    studio.midi_take = Some(take);
    let node = Studio::track_midi_node(1).unwrap();
    let routed = |event| RoutedMidi {
        port: Arc::from("Port A"),
        event,
        time_ns: 0,
        node: Some(node),
        delivered: true,
        retrigger_release: None,
        delivery_id: 0,
    };
    studio.playhead_frame = 0;
    studio.apply_routed_midi(routed(MidiInputEvent::NoteOn {
        channel: 0,
        note: 60,
        velocity: 90,
    }));
    studio.apply_routed_midi(routed(MidiInputEvent::PolyPressure {
        channel: 0,
        note: 60,
        value: 100,
    }));
    studio.apply_routed_midi(routed(MidiInputEvent::NoteOn {
        channel: 1,
        note: 64,
        velocity: 100,
    }));
    studio.apply_routed_midi(routed(MidiInputEvent::PolyPressure {
        channel: 1,
        note: 64,
        value: 80,
    }));
    studio.playhead_frame = 12_000;
    studio.apply_routed_midi(routed(MidiInputEvent::ControlChange {
        channel: 0,
        controller: 121,
        value: 0,
    }));
    studio.playhead_frame = 24_000;
    studio.apply_routed_midi(routed(MidiInputEvent::NoteOff {
        channel: 0,
        note: 60,
    }));
    studio.apply_routed_midi(routed(MidiInputEvent::NoteOff {
        channel: 1,
        note: 64,
    }));
    let (_, clip, _) = studio.midi_take.take().unwrap().finish(24_000);
    let master = clip.notes.iter().find(|note| note.pitch == 60).unwrap();
    let member = clip.notes.iter().find(|note| note.pitch == 64).unwrap();
    let master_expression = master
        .expression
        .as_ref()
        .expect("master pressure expression");
    let member_expression = member.expression.as_ref().unwrap();
    let reset_tick = studio.tick_at_frame(12_000);
    let master_pressure: Vec<_> = master_expression
        .pressure
        .iter()
        .map(|point| (point.tick, point.value))
        .collect();
    assert!(
        master_pressure
            .iter()
            .any(|&(tick, value)| tick < reset_tick && value == 100),
        "master pressure before reset: {master_pressure:?}"
    );
    assert_eq!(
        master_pressure.last().copied(),
        Some((reset_tick, 0)),
        "master CC121 must record a neutral pressure point: {master_pressure:?}"
    );
    assert_eq!(
        member_expression.pressure.last().map(|point| point.value),
        Some(80),
        "master CC121 must not reset an unaffected member channel"
    );
}

#[test]
fn master_cc121_records_discrete_lane_resets_for_routed_and_retrospective_takes() {
    let assert_clip_resets = |clip: &MidiClip, label: &str| {
        let check = |target: ControllerTarget, old: u16, rest: u16| {
            let lane = clip
                .controller(target)
                .unwrap_or_else(|| panic!("{label}: missing lane {target:?}"));
            assert_eq!(
                target.to_raw(lane.value_at(240).unwrap()),
                old,
                "{label}: {target:?} must hold its pre-reset value without a ramp"
            );
            assert_eq!(
                target.to_raw(lane.value_at(480).unwrap()),
                rest,
                "{label}: {target:?} reset at the CC121 frame"
            );
            assert!(
                lane.points.iter().any(|point| {
                    point.time.ticks() < 480 && target.to_raw(point.value) == old && point.step
                }),
                "{label}: missing anchored hold before reset for {target:?}: {:?}",
                lane.points
            );
            assert!(
                lane.points.iter().any(|point| {
                    point.time.ticks() == 480 && target.to_raw(point.value) == rest && point.step
                }),
                "{label}: missing discrete reset point for {target:?}: {:?}",
                lane.points
            );
            let values: Vec<u16> =
                daw_core::clip_controller_events(std::slice::from_ref(lane), 960, true)
                    .into_iter()
                    .filter(|event| event.target == target)
                    .map(|event| event.raw)
                    .collect();
            assert!(
                !values
                    .windows(2)
                    .any(|pair| { pair[0] != old && pair[0] != rest && pair[1] == rest }),
                "{label}: {target:?} replay ramped toward reset before CC121: {values:?}"
            );
            assert!(
                values.contains(&old) && values.contains(&rest),
                "{values:?}"
            );
        };
        check(ControllerTarget::PitchBend, 12_288, 8192);
        check(ControllerTarget::ChannelPressure, 80, 0);
        check(ControllerTarget::Cc(1), 90, 0);
        check(ControllerTarget::Cc(64), 127, 0);
    };

    // Actual routed live path through an active take.
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Master lane resets", Tempo::default());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.midi_mpe_recording = true;
    studio.next_id = 10;
    let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    studio.midi_take = Some(take);
    let node = Studio::track_midi_node(1).unwrap();
    let routed = |event| RoutedMidi {
        port: Arc::from("Port A"),
        event,
        time_ns: 0,
        node: Some(node),
        delivered: true,
        retrigger_release: None,
        delivery_id: 0,
    };
    studio.playhead_frame = 0;
    studio.apply_routed_midi(routed(MidiInputEvent::NoteOn {
        channel: 0,
        note: 60,
        velocity: 90,
    }));
    studio.apply_routed_midi(routed(MidiInputEvent::PitchBend {
        channel: 0,
        value: 12_288,
    }));
    studio.apply_routed_midi(routed(MidiInputEvent::ChannelPressure {
        channel: 0,
        value: 80,
    }));
    studio.apply_routed_midi(routed(MidiInputEvent::ControlChange {
        channel: 0,
        controller: 1,
        value: 90,
    }));
    studio.apply_routed_midi(routed(MidiInputEvent::Sustain {
        channel: 0,
        value: 127,
    }));
    studio.playhead_frame = 12_000;
    studio.apply_routed_midi(routed(MidiInputEvent::ControlChange {
        channel: 0,
        controller: 121,
        value: 0,
    }));
    studio.playhead_frame = 24_000;
    studio.apply_routed_midi(routed(MidiInputEvent::NoteOff {
        channel: 0,
        note: 60,
    }));
    let (_, routed_clip, _) = studio.midi_take.take().unwrap().finish(24_000);
    assert_clip_resets(&routed_clip, "routed");

    // Retrospective capture path reconstructs the same discrete rests.
    let mut retrospective = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
    retrospective.mpe_enabled = true;
    let captured = |frame: u64, message: LiveMidiMessage| CapturedMidi {
        time_ns: frame,
        channel: 0,
        message,
        position: CapturePosition::Stopped,
        port: Arc::from("Port A"),
        effective_channel: None,
        sequence: 0,
        restore: false,
        delivery_id: 0,
    };
    assert!(retrospective.capture_message(captured(0, LiveMidiMessage::NoteOn(60, 90)), 0,));
    assert!(retrospective.capture_message(captured(0, LiveMidiMessage::PitchBend(12_288)), 0,));
    assert!(retrospective.capture_message(captured(0, LiveMidiMessage::ChannelPressure(80)), 0,));
    assert!(retrospective.capture_message(captured(0, LiveMidiMessage::ControlChange(1, 90)), 0,));
    assert!(retrospective.capture_message(captured(0, LiveMidiMessage::Sustain(127)), 0,));
    assert!(retrospective.capture_message(
        captured(12_000, LiveMidiMessage::ControlChange(121, 0)),
        12_000,
    ));
    assert!(retrospective.capture_message(captured(24_000, LiveMidiMessage::NoteOff(60)), 24_000,));
    let (_, captured_clip, _) = retrospective.finish(24_000);
    assert_clip_resets(&captured_clip, "retrospective");
}

#[test]
fn delivered_cc121_resets_poly_pressure_per_channel() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Reset", Tempo::default());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.midi_mpe_recording = true;
    studio.next_id = 10;
    let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    studio.midi_take = Some(take);
    let node = Studio::track_midi_node(1).unwrap();
    let routed = |event| RoutedMidi {
        port: Arc::from("Port A"),
        event,
        time_ns: 0,
        node: Some(node),
        delivered: true,
        retrigger_release: None,
        delivery_id: 0,
    };
    studio.playhead_frame = 0;
    for channel in [1, 2] {
        studio.apply_routed_midi(routed(MidiInputEvent::NoteOn {
            channel,
            note: 60,
            velocity: 90 + channel,
        }));
        studio.apply_routed_midi(routed(MidiInputEvent::PolyPressure {
            channel,
            note: 60,
            value: 60 + channel * 10,
        }));
    }
    studio.playhead_frame = 12_000;
    studio.apply_routed_midi(routed(MidiInputEvent::ControlChange {
        channel: 1,
        controller: 121,
        value: 0,
    }));
    studio.playhead_frame = 24_000;
    for channel in [1, 2] {
        studio.apply_routed_midi(routed(MidiInputEvent::NoteOff { channel, note: 60 }));
    }
    let (_, clip, _) = studio.midi_take.take().unwrap().finish(24_000);
    let first = clip
        .notes
        .iter()
        .find(|note| {
            note.expression
                .as_ref()
                .is_some_and(|e| e.channel == Some(1))
        })
        .unwrap();
    let second = clip
        .notes
        .iter()
        .find(|note| {
            note.expression
                .as_ref()
                .is_some_and(|e| e.channel == Some(2))
        })
        .unwrap();
    let a = first.expression.as_ref().unwrap();
    let b = second.expression.as_ref().unwrap();
    assert!(
        a.pressure.last().unwrap().value == 0,
        "channel 1 poly pressure reset"
    );
    assert!(
        b.pressure.last().unwrap().value == 80,
        "channel 2 poly pressure untouched"
    );
}

#[test]
fn parses_note_on_off_velocity_zero_and_panic() {
    assert_eq!(
        decode_midi_message(&[0x92, 60, 110]),
        Some(MidiInputEvent::NoteOn {
            channel: 2,
            note: 60,
            velocity: 110
        })
    );
    assert_eq!(
        decode_midi_message(&[0x92, 60, 0]),
        Some(MidiInputEvent::NoteOff {
            channel: 2,
            note: 60
        })
    );
    assert_eq!(
        decode_midi_message(&[0x83, 42, 64]),
        Some(MidiInputEvent::NoteOff {
            channel: 3,
            note: 42
        })
    );
    assert_eq!(
        decode_midi_message(&[0xb3, 123, 0]),
        Some(MidiInputEvent::AllNotesOff { channel: 3 })
    );
    assert_eq!(decode_midi_message(&[0xf8]), None);
    assert_eq!(decode_midi_message(&[0x90, 61]), None);
    assert_eq!(decode_midi_message(&[0x90, 128, 64]), None);
}

#[test]
fn decodes_builtin_instrument_controls() {
    assert_eq!(
        decode_midi_message(&[0xb2, 1, 42]),
        Some(MidiInputEvent::ControlChange {
            channel: 2,
            controller: 1,
            value: 42
        })
    );
    assert_eq!(
        decode_midi_message(&[0xc3, 5]),
        Some(MidiInputEvent::ProgramChange {
            channel: 3,
            program: 5
        })
    );
    assert_eq!(decode_midi_message(&[0xc3, 128]), None);
}
