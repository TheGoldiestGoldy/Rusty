// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn keys() -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Capture", Tempo::from_bpm(120.0).unwrap());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.next_id = 10;
    studio
}

fn riff(router: &mut LiveMidiRouter) {
    for (index, note) in [60, 64, 67].into_iter().enumerate() {
        let time = (index as u64) * 600_000_000;
        router.route(
            MidiInputEvent::NoteOn {
                channel: 0,
                note,
                velocity: 98,
            },
            time,
        );
        router.route(
            MidiInputEvent::NoteOff { channel: 0, note },
            time + 150_000_000,
        );
    }
}

#[test]
fn retrospective_capture_cc121_resets_member_expression() {
    let mut studio = keys();
    studio.midi_mpe_recording = true;
    studio.sync_live_midi();
    let mut router = LiveMidiRouter::new(studio.midi_live.clone());
    router.route(
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 12_288,
        },
        0,
    );
    router.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        0,
    );
    router.route(
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 121,
            value: 0,
        },
        100_000_000,
    );
    router.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        },
        150_000_000,
    );
    router.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        300_000_000,
    );
    router.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 64,
        },
        300_000_000,
    );
    studio.capture_recent_midi(500_000_000);
    let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
        panic!("expected a MIDI clip")
    };
    assert_eq!(midi.notes.len(), 2);
    let first = midi.notes.iter().find(|note| note.pitch == 60).unwrap();
    let second = midi.notes.iter().find(|note| note.pitch == 64).unwrap();
    let a = first.expression.as_ref().unwrap();
    let b = second.expression.as_ref().unwrap();
    assert_eq!(
        a.pitch.last().unwrap().value,
        8192,
        "CC121 must reset the held note's pitch curve"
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
fn retrospective_capture_master_cc121_resets_poly_pressure() {
    use daw_core::model::NoteExpressionKind;
    let mut studio = keys();
    studio.midi_mpe_recording = true;
    studio.sync_live_midi();
    let mut router = LiveMidiRouter::new(studio.midi_live.clone());
    router.route(
        MidiInputEvent::NoteOn {
            channel: 0,
            note: 60,
            velocity: 90,
        },
        0,
    );
    router.route(
        MidiInputEvent::PolyPressure {
            channel: 0,
            note: 60,
            value: 90,
        },
        100_000_000,
    );
    router.route(
        MidiInputEvent::ControlChange {
            channel: 0,
            controller: 121,
            value: 0,
        },
        150_000_000,
    );
    router.route(
        MidiInputEvent::NoteOff {
            channel: 0,
            note: 60,
        },
        300_000_000,
    );
    studio.capture_recent_midi(500_000_000);
    let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
        panic!("expected a MIDI clip")
    };
    let note = midi.notes.iter().find(|note| note.pitch == 60).unwrap();
    let expression = note
        .expression
        .as_ref()
        .expect("master poly pressure expression");
    assert_eq!(
        expression.pressure.last().map(|point| point.value),
        Some(0),
        "retrospective capture CC121 must reset master-channel poly pressure"
    );
    let events = expression.events(note.duration.ticks());
    let pressures: Vec<_> = events
        .iter()
        .filter_map(|(_, kind)| match kind {
            NoteExpressionKind::Pressure(value) => Some(*value),
            _ => None,
        })
        .collect();
    let reset = pressures
        .iter()
        .position(|value| *value == 0)
        .expect("neutral master pressure after CC121");
    assert!(
        pressures[..reset].iter().all(|value| *value == 90),
        "pressure ramped before master CC121: {pressures:?}"
    );
}

#[test]
fn brief201_capture_midi_rejects_frozen_arrangement_target_from_session() {
    let mut studio = keys();
    studio.view = View::Session;
    studio.project.tracks[0].frozen = Some(daw_core::FrozenRender {
        path: "unused.wav".into(),
        frames: 1,
    });
    studio.sync_live_midi();
    riff(&mut LiveMidiRouter::new(studio.midi_live.clone()));
    let before = studio.project.clone();
    let undo = studio.history.undo_len();

    studio.capture_recent_midi(1_500_000_000);

    assert_eq!(studio.project, before);
    assert_eq!(studio.history.undo_len(), undo);
    assert!(
        studio
            .error
            .as_deref()
            .is_some_and(|error| error.starts_with("unfreeze"))
    );

    studio.session_append_midi(1, 1);
    assert!(studio.project.tracks[0].session_slots.contains_key(&1));
    assert!(studio.project.tracks[0].clips.is_empty());
}

#[test]
fn stopped_midi_capture_detects_tempo_and_undoes_clip_and_tempo_together() {
    let mut studio = keys();
    studio.playhead_frame = 48_000;
    studio.sync_live_midi();
    riff(&mut LiveMidiRouter::new(studio.midi_live.clone()));
    studio.capture_recent_midi(1_500_000_000);
    let clip = &studio.project.tracks[0].clips[0];
    let ClipKind::Midi(midi) = &clip.kind else {
        panic!("expected a MIDI clip")
    };
    assert_eq!(clip.start.ticks(), 2 * PPQ);
    assert_eq!(
        midi.notes
            .iter()
            .map(|note| (
                note.pitch,
                note.start.ticks(),
                note.duration.ticks(),
                note.velocity
            ))
            .collect::<Vec<_>>(),
        vec![
            (60, 0, PPQ / 4, 98),
            (64, PPQ, PPQ / 4, 98),
            (67, 2 * PPQ, PPQ / 4, 98)
        ]
    );
    assert_eq!(
        studio
            .project
            .tempo_map
            .tempo_at(MusicalTime::ZERO)
            .unwrap()
            .bpm(),
        100.0
    );
    studio.history_step(false);
    assert!(studio.project.tracks[0].clips.is_empty());
    assert_eq!(
        studio
            .project
            .tempo_map
            .tempo_at(MusicalTime::ZERO)
            .unwrap()
            .bpm(),
        120.0
    );
    studio.history_step(true);
    assert_eq!(studio.project.tracks[0].clips.len(), 1);
}

#[test]
fn recent_capture_records_member_expression_and_requires_mpe_opt_in() {
    let mut studio = keys();
    studio.midi_mpe_recording = true;
    studio.sync_live_midi();
    let mut router = LiveMidiRouter::new(studio.midi_live.clone());
    router.route(
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 10_000,
        },
        0,
    );
    router.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        0,
    );
    router.route(
        MidiInputEvent::NoteOn {
            channel: 2,
            note: 60,
            velocity: 91,
        },
        0,
    );
    router.route(
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 74,
            value: 100,
        },
        100_000_000,
    );
    router.route(
        MidiInputEvent::ChannelPressure {
            channel: 2,
            value: 70,
        },
        100_000_000,
    );
    router.route(
        MidiInputEvent::PolyPressure {
            channel: 1,
            note: 60,
            value: 55,
        },
        100_000_000,
    );
    router.route(
        MidiInputEvent::PitchBend {
            channel: 2,
            value: 4096,
        },
        100_000_000,
    );
    router.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        200_000_000,
    );
    router.route(
        MidiInputEvent::NoteOff {
            channel: 2,
            note: 60,
        },
        200_000_000,
    );
    // Normal UI polling leaves the current live controller snapshot at
    // the latest gesture; retrospective capture must not seed the
    // reconstructed note-on from it.
    studio.midi_mpe_pitch = [12_288; 16];
    studio.midi_mpe_pressure = [100; 16];
    studio.midi_mpe_timbre = [100; 16];
    studio.capture_recent_midi(500_000_000);
    let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
        panic!("expected a MIDI clip")
    };
    assert_eq!(midi.notes.len(), 2);
    let first = midi.notes.iter().find(|note| note.velocity == 90).unwrap();
    let second = midi.notes.iter().find(|note| note.velocity == 91).unwrap();
    let a = first.expression.as_ref().unwrap();
    let b = second.expression.as_ref().unwrap();
    assert_eq!(a.channel, Some(1));
    assert_eq!(a.pitch[0].value, 10_000);
    assert_eq!(a.pitch.last().unwrap().value, 10_000);
    assert_eq!(a.pressure[0].value, 0);
    assert_eq!(a.timbre[0].value, 64);
    assert_eq!(a.timbre.last().unwrap().value, 100);
    assert_eq!(a.pressure.last().unwrap().value, 55);
    assert_eq!(b.channel, Some(2));
    assert_eq!(b.pitch[0].value, 8192);
    assert_eq!(b.pitch.last().unwrap().value, 4096);
    assert_eq!(b.pressure[0].value, 0);
    assert_eq!(b.pressure.last().unwrap().value, 70);
    assert_eq!(b.timbre[0].value, 64);
    assert_eq!(b.timbre.last().unwrap().value, 64);

    let mut plain = keys();
    plain.sync_live_midi();
    let mut router = LiveMidiRouter::new(plain.midi_live.clone());
    router.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        0,
    );
    router.route(
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 10_000,
        },
        100_000_000,
    );
    router.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        200_000_000,
    );
    plain.capture_recent_midi(500_000_000);
    let ClipKind::Midi(midi) = &plain.project.tracks[0].clips[0].kind else {
        panic!("expected a MIDI clip")
    };
    assert!(midi.notes[0].expression.is_none());
}

#[test]
fn stopped_midi_capture_preserves_tempo_when_session_has_material() {
    let mut studio = keys();
    studio.project.tracks[0].session_slots.insert(
        5,
        Clip {
            id: 2,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(MidiClip::new(Vec::new())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        },
    );
    studio.sync_live_midi();
    riff(&mut LiveMidiRouter::new(studio.midi_live.clone()));
    studio.capture_recent_midi(1_500_000_000);
    let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
        panic!("expected a MIDI clip")
    };
    assert_eq!(midi.notes[1].start.ticks(), PPQ * 6 / 5);
    assert_eq!(
        studio
            .project
            .tempo_map
            .tempo_at(MusicalTime::ZERO)
            .unwrap()
            .bpm(),
        120.0
    );
}

#[test]
fn playing_midi_capture_keeps_frames_across_delayed_reads_and_seeks() {
    let mut studio = keys();
    let node = Studio::track_midi_node(1).unwrap();
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::midi(node))
        .add_node(NodeSpec::master(MASTER_ID))
        .route(node, MASTER_ID, 1.0);
    let (mut controller, mut engine) = daw_engine::create_engine(builder.build().unwrap());
    studio.sync_live_midi();
    *studio.midi_live.sender.lock().unwrap() = Some(controller.live_midi_sender());
    let mut router = LiveMidiRouter::new(studio.midi_live.clone());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0; 480];
    engine.process_interleaved_at(&mut output, 2, 995_000_000);
    // 240 frames per 5 ms at 48 kHz. The renderer adds one buffer, so
    // these two messages land at 24,288 and 24,768 respectively.
    controller.seek_arrangement(24_000, 1).unwrap();
    engine.process_interleaved_at(&mut output, 2, 1_000_000_000);
    router.route(
        MidiInputEvent::NoteOn {
            channel: 0,
            note: 72,
            velocity: 99,
        },
        1_001_000_000,
    );
    engine.process_interleaved_at(&mut output, 2, 1_005_000_000);
    engine.process_interleaved_at(&mut output, 2, 1_010_000_000);
    router.route(
        MidiInputEvent::NoteOff {
            channel: 0,
            note: 72,
        },
        1_011_000_000,
    );
    engine.process_interleaved_at(&mut output, 2, 1_015_000_000);
    controller.seek_arrangement(192_000, 2).unwrap();
    engine.process_interleaved_at(&mut output, 2, 1_020_000_000);
    studio.playhead_frame = 192_000;
    studio.capture_recent_midi(1_040_000_000);
    let clip = &studio.project.tracks[0].clips[0];
    let ClipKind::Midi(midi) = &clip.kind else {
        panic!("expected a MIDI clip")
    };
    let tick = |frame| studio.tick_at_frame(frame);
    assert_eq!(clip.start.ticks(), tick(24_288));
    assert_eq!(midi.notes.len(), 1);
    assert_eq!((midi.notes[0].pitch, midi.notes[0].velocity), (72, 99));
    assert_eq!(midi.notes[0].duration.ticks(), tick(24_768) - tick(24_288));
}

#[test]
fn midi_capture_releases_notes_after_selection_changes_and_copies_to_armed_tracks() {
    let mut studio = keys();
    studio
        .project
        .tracks
        .push(Track::new(2, "Armed", TrackKind::Midi));
    studio
        .project
        .tracks
        .push(Track::new(3, "Other", TrackKind::Midi));
    studio.project.tracks[1].armed = true;
    studio.sync_live_midi();
    let mut router = LiveMidiRouter::new(studio.midi_live.clone());
    router.route(
        MidiInputEvent::NoteOn {
            channel: 0,
            note: 62,
            velocity: 99,
        },
        0,
    );
    studio.selected_track = Some(3);
    studio.sync_live_midi();
    router.route(
        MidiInputEvent::NoteOff {
            channel: 0,
            note: 62,
        },
        250_000_000,
    );
    studio.capture_recent_midi(500_000_000);
    assert!(studio.project.tracks[2].clips.is_empty());
    for track in [1, 2] {
        studio.selected_track = Some(track);
        studio.capture_recent_midi(500_000_000);
        let ClipKind::Midi(midi) = &studio.project.tracks[(track - 1) as usize].clips[0].kind
        else {
            panic!("expected a MIDI clip")
        };
        assert_eq!(midi.notes[0].duration.ticks(), PPQ / 2);
    }
}

#[test]
fn midi_capture_uses_the_latest_loop_pass_even_when_frames_increase() {
    let event = |time_ns, frame, clock_origin| CapturedMidi {
        time_ns,
        channel: 0,
        message: LiveMidiMessage::NoteOn(60, 100),
        position: CapturePosition::Playing {
            frame,
            sample_rate: 48_000,
            seek_revision: 10,
            clock_origin,
        },
        port: Arc::from("Test"),
        effective_channel: None,
        sequence: 0,
        restore: false,
        delivery_id: 0,
    };
    let events = [event(1, 200, 0), event(2, 220, 0), event(3, 250, -1000)];
    let passage = recent_midi_passage(&events);
    assert_eq!(passage.len(), 1);
    assert_eq!(passage[0].time_ns, 3);
}

#[test]
fn midi_capture_shortcut_inserts_once_when_held() {
    let mut studio = keys();
    studio.sync_live_midi();
    let mut router = LiveMidiRouter::new(studio.midi_live.clone());
    let time = live_clock_ns();
    router.route(
        MidiInputEvent::NoteOn {
            channel: 0,
            note: 69,
            velocity: 100,
        },
        time,
    );
    router.route(
        MidiInputEvent::NoteOff {
            channel: 0,
            note: 69,
        },
        time,
    );
    let ctx = eg_test_context();
    let modifiers = egui::Modifiers {
        ctrl: true,
        command: true,
        shift: true,
        ..Default::default()
    };
    for repeat in [false, true] {
        let _ = ctx.run(
            egui::RawInput {
                modifiers,
                events: vec![egui::Event::Key {
                    key: egui::Key::R,
                    physical_key: None,
                    pressed: true,
                    repeat,
                    modifiers,
                }],
                ..Default::default()
            },
            |ctx| studio.handle_midi_capture_shortcut(ctx),
        );
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
    }
}
#[test]
fn retrospective_disabled_mpe_nonzero_cc121_resets_ordinary_lanes() {
    let mut studio = keys();
    studio.midi_mpe_recording = false;
    studio.sync_live_midi();
    let mut router = LiveMidiRouter::new(studio.midi_live.clone());
    router.route(
        MidiInputEvent::NoteOn {
            channel: 2,
            note: 60,
            velocity: 90,
        },
        0,
    );
    router.route(
        MidiInputEvent::Sustain {
            channel: 2,
            value: 127,
        },
        50_000_000,
    );
    router.route(
        MidiInputEvent::PitchBend {
            channel: 2,
            value: 12_000,
        },
        60_000_000,
    );
    router.route(
        MidiInputEvent::ControlChange {
            channel: 2,
            controller: 121,
            value: 0,
        },
        100_000_000,
    );
    router.route(
        MidiInputEvent::NoteOff {
            channel: 2,
            note: 60,
        },
        200_000_000,
    );
    studio.capture_recent_midi(300_000_000);
    let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
        panic!("expected a MIDI clip")
    };
    let sustain = midi
        .controller(ControllerTarget::Cc(64))
        .expect("recorded sustain lane");
    assert_eq!(
        ControllerTarget::Cc(64).to_raw(sustain.points.last().unwrap().value),
        0,
        "disabled-MPE nonzero-channel CC121 must reset sustain"
    );
    let bend = midi
        .controller(ControllerTarget::PitchBend)
        .expect("recorded bend lane");
    assert_eq!(
        ControllerTarget::PitchBend.to_raw(bend.points.last().unwrap().value),
        8192,
        "disabled-MPE nonzero-channel CC121 must reset pitch bend"
    );
}

#[test]
fn retrospective_member_sustain_keeps_effective_port_channels() {
    let mut studio = keys();
    studio.midi_mpe_recording = true;
    studio.sync_live_midi();
    let shared = studio.midi_live.clone();
    let targets = Arc::clone(&studio.midi_live.targets);
    let mut port_a = LiveMidiRouter::with_port(
        shared.clone(),
        "Port A".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let mut port_b = LiveMidiRouter::with_port(
        shared,
        "Port B".into(),
        targets,
        Arc::new(AtomicBool::new(true)),
    );
    port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        0,
    );
    port_a.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
        10_000_000,
    );
    port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        },
        20_000_000,
    );
    port_b.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
        30_000_000,
    );
    port_a.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        200_000_000,
    );
    port_b.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 64,
        },
        210_000_000,
    );
    port_a.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 0,
        },
        220_000_000,
    );
    port_b.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 0,
        },
        230_000_000,
    );
    studio.capture_recent_midi(300_000_000);
    let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
        panic!("expected a MIDI clip")
    };
    let mut lanes: Vec<_> = midi
        .controllers
        .iter()
        .filter(|lane| lane.target == ControllerTarget::Cc(64))
        .collect();
    lanes.sort_by_key(|lane| lane.midi_channel);
    assert_eq!(lanes.len(), 2, "captured sustain lanes missing");
    assert_eq!(lanes[0].midi_channel, Some(1));
    assert_eq!(lanes[1].midi_channel, Some(2));
    for lane in lanes {
        assert_eq!(
            ControllerTarget::Cc(64).to_raw(lane.points.first().unwrap().value),
            127
        );
        assert_eq!(
            ControllerTarget::Cc(64).to_raw(lane.points.last().unwrap().value),
            0
        );
    }
}

#[test]
fn retrospective_keeps_sustained_owner_channel_when_another_port_plays() {
    let mut studio = keys();
    studio.midi_mpe_recording = true;
    studio.sync_live_midi();
    let shared = studio.midi_live.clone();
    let targets = Arc::clone(&studio.midi_live.targets);
    let mut port_a = LiveMidiRouter::with_port(
        shared.clone(),
        "Port A".into(),
        Arc::clone(&targets),
        Arc::new(AtomicBool::new(true)),
    );
    let mut port_b = LiveMidiRouter::with_port(
        shared,
        "Port B".into(),
        targets,
        Arc::new(AtomicBool::new(true)),
    );
    port_a.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        },
        0,
    );
    port_a.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 127,
        },
        10_000_000,
    );
    port_a.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        },
        20_000_000,
    );
    port_b.route(
        MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        },
        30_000_000,
    );
    port_b.route(
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 12_000,
        },
        35_000_000,
    );
    port_a.route(
        MidiInputEvent::Sustain {
            channel: 1,
            value: 0,
        },
        40_000_000,
    );
    port_b.route(
        MidiInputEvent::PitchBend {
            channel: 1,
            value: 7_000,
        },
        45_000_000,
    );
    port_b.route(
        MidiInputEvent::NoteOff {
            channel: 1,
            note: 64,
        },
        50_000_000,
    );
    studio.capture_recent_midi(60_000_000);
    let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
        panic!("expected a MIDI clip")
    };
    let a = midi
        .notes
        .iter()
        .find(|note| note.velocity == 90)
        .expect("A note");
    let b = midi
        .notes
        .iter()
        .find(|note| note.velocity == 100)
        .expect("B note");
    assert_eq!(a.expression.as_ref().unwrap().channel, Some(1));
    assert_eq!(
        b.expression.as_ref().unwrap().channel,
        Some(2),
        "B must keep the channel it received while A sustained member 1"
    );
    let lanes: Vec<_> = midi
        .controllers
        .iter()
        .filter(|lane| lane.target == ControllerTarget::Cc(64))
        .collect();
    assert_eq!(lanes.len(), 1, "only A pressed sustain: {lanes:?}");
    assert_eq!(lanes[0].midi_channel, Some(1));
    assert_eq!(
        ControllerTarget::Cc(64).to_raw(lanes[0].points.first().unwrap().value),
        127
    );
    assert_eq!(
        ControllerTarget::Cc(64).to_raw(lanes[0].points.last().unwrap().value),
        0
    );
    let bends: Vec<_> = b
        .expression
        .as_ref()
        .unwrap()
        .pitch
        .iter()
        .map(|point| point.value)
        .collect();
    assert!(
        bends.contains(&12_000) && bends.contains(&7_000),
        "{bends:?}"
    );
}

#[test]
fn retrospective_controller_reservation_is_released_on_cc121_and_panic() {
    for panic in [false, true] {
        let mut studio = keys();
        studio.midi_mpe_recording = true;
        studio.sync_live_midi();
        let shared = studio.midi_live.clone();
        let targets = Arc::clone(&studio.midi_live.targets);
        let mut port_a = LiveMidiRouter::with_port(
            shared.clone(),
            "Port A".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let mut port_b = LiveMidiRouter::with_port(
            shared,
            "Port B".into(),
            targets,
            Arc::new(AtomicBool::new(true)),
        );
        // Controller-only sustain reserves member 1 before any note.
        port_a.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            0,
        );
        port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            10_000_000,
        );
        if panic {
            port_a.route(MidiInputEvent::AllNotesOff { channel: 1 }, 20_000_000);
        } else {
            port_a.route(
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 121,
                    value: 0,
                },
                20_000_000,
            );
        }
        port_b.route(
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 9_000,
            },
            25_000_000,
        );
        port_b.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            30_000_000,
        );
        studio.capture_recent_midi(40_000_000);
        let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected a MIDI clip")
        };
        let note = midi
            .notes
            .iter()
            .find(|note| note.pitch == 60)
            .expect("B note");
        assert_eq!(note.expression.as_ref().unwrap().channel, Some(2));
        let sustain = midi
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(64))
            .expect("A sustain lane");
        assert_eq!(sustain.midi_channel, Some(1));
        assert_eq!(
            ControllerTarget::Cc(64).to_raw(sustain.points.first().unwrap().value),
            127
        );
        assert_eq!(
            ControllerTarget::Cc(64).to_raw(sustain.points.last().unwrap().value),
            0,
            "panic={panic}: reservation reset must return the pedal to rest"
        );
    }
}
