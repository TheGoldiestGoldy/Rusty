// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn recorded_member_sustain_first_event_timing_survives_replay_and_export() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Late sustain", Tempo::from_bpm(120.0).unwrap());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.next_id = 10;
    studio.view = View::Arrangement;
    let port: Arc<str> = Arc::from("Port A");
    let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    take.note_on_from_port_with_channel(
        1,
        60,
        90,
        frame_at(&studio, 0),
        Arc::clone(&port),
        Some(1),
    );
    take.note_off_from_port(1, 60, frame_at(&studio, 120), &port);
    take.member_controller(1, ControllerTarget::Cc(64), 127, frame_at(&studio, 480));
    let (_, clip, duration) = take.finish(frame_at(&studio, 960));
    let lane = clip
        .controller(ControllerTarget::Cc(64))
        .expect("member sustain lane");
    assert_eq!(lane.midi_channel, Some(1));
    assert!(lane.start_at_first);
    assert_eq!(lane.points[0].time.ticks(), 480);
    let events = daw_core::clip_controller_events(&clip.controllers, 960, false);
    assert!(
        events
            .iter()
            .all(|event| event.target != ControllerTarget::Cc(64) || event.tick >= 480),
        "recorded sustain leaked to tick zero: {events:?}"
    );
    let clip_id = clip_export_id(studio.next_id);
    studio.project.tracks[0].clips.push(Clip {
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
    studio.selected_clip = Some(clip_id);
    let compiled = studio.compiled_midi_events();
    let sustain = |events: &[(u64, daw_engine::EngineCommand)]| {
        events
            .iter()
            .filter_map(|(frame, command)| match command {
                daw_engine::EngineCommand::LiveMidi {
                    channel: 1,
                    message: daw_engine::live_plugin::LiveMidiMessage::ControlChange(64, 127),
                    ..
                } => Some(*frame),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(sustain(&compiled), vec![studio.tick_to_frame(480)]);
    assert!(!sustain(&compiled).contains(&studio.tick_to_frame(0)));

    // Direct retrospective capture uses the same timed lane.
    let mut replay = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
    replay.mpe_enabled = true;
    let captured = |frame, message: LiveMidiMessage, effective| CapturedMidi {
        time_ns: frame,
        channel: 1,
        message,
        position: CapturePosition::Playing {
            frame,
            sample_rate: 48_000,
            seek_revision: 0,
            clock_origin: 0,
        },
        port: Arc::clone(&port),
        effective_channel: effective,
        sequence: 0,
        restore: false,
        delivery_id: 0,
    };
    assert!(replay.capture_message(
        captured(
            frame_at(&studio, 0),
            LiveMidiMessage::NoteOn(60, 90),
            Some(1)
        ),
        frame_at(&studio, 0),
    ));
    assert!(replay.capture_message(
        captured(
            frame_at(&studio, 120),
            LiveMidiMessage::NoteOff(60),
            Some(1)
        ),
        frame_at(&studio, 120),
    ));
    assert!(replay.capture_message(
        captured(
            frame_at(&studio, 480),
            LiveMidiMessage::Sustain(127),
            Some(1)
        ),
        frame_at(&studio, 480),
    ));
    let (_, captured_clip, _) = replay.finish(frame_at(&studio, 960));
    let lane = captured_clip
        .controller(ControllerTarget::Cc(64))
        .expect("retrospective sustain lane");
    assert!(lane.start_at_first);
    assert_eq!(lane.points[0].time.ticks(), 480);
    let events = daw_core::clip_controller_events(&captured_clip.controllers, 960, false);
    assert!(
        events
            .iter()
            .all(|event| { event.target != ControllerTarget::Cc(64) || event.tick >= 480 })
    );

    let (bytes, _) = studio.midi_export_bytes(true).unwrap();
    let imported = daw_core::import_midi(&bytes).unwrap();
    let track = imported
        .tracks
        .iter()
        .find(|track| track.channel == 1)
        .expect("exported channel 1");
    let lane = track
        .clip
        .controller(ControllerTarget::Cc(64))
        .expect("exported sustain lane");
    assert!(
        lane.points
            .first()
            .is_some_and(|point| point.time.ticks() == 480),
        "SMF export must not move sustain to tick zero: {:?}",
        lane.points
    );
}

fn clip_export_id(next_id: u64) -> u64 {
    next_id
}

fn frame_at(studio: &Studio, tick: i64) -> u64 {
    studio.tick_to_frame(tick)
}

#[test]
fn arrangement_overdub_merges_member_lanes_by_channel_and_preserves_timing() {
    for preload in [false, true] {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Overdub", Tempo::from_bpm(120.0).unwrap());
        let mut track = Track::new(1, "Keys", TrackKind::Midi);
        let mut existing = MidiClip::new(vec![MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 48,
            velocity: 90,
            muted: false,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(240),
        }]);
        if preload {
            for channel in [1u8, 2u8] {
                let mut lane = ControllerLane::new(ControllerTarget::Cc(64));
                lane.midi_channel = Some(channel);
                lane.start_at_first = true;
                lane.set_point(0, ControllerTarget::Cc(64).from_raw(0), true);
                existing.controllers.push(lane);
            }
        }
        let clip_id = 7;
        track.clips.push(Clip {
            id: clip_id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(existing),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks = vec![track];
        studio.selected_track = Some(1);
        studio.next_id = 10;
        studio.view = View::Arrangement;
        studio.midi_overdub = true;
        let start_frame = studio.tick_to_frame(PPQ);
        let mut take = MidiTake::new(1, start_frame, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        take.overdub_clip = studio.midi_overdub_target(1, take.start_tick);
        assert_eq!(take.overdub_clip, Some(clip_id));
        take.member_controller(
            1,
            ControllerTarget::Cc(64),
            127,
            studio.tick_to_frame(PPQ + 120),
        );
        take.member_controller(
            1,
            ControllerTarget::Cc(64),
            0,
            studio.tick_to_frame(PPQ + 240),
        );
        take.member_controller(
            2,
            ControllerTarget::Cc(64),
            127,
            studio.tick_to_frame(PPQ + 60),
        );
        take.member_controller(
            2,
            ControllerTarget::Cc(64),
            0,
            studio.tick_to_frame(PPQ + 300),
        );
        studio.midi_take = Some(take);
        studio.playhead_frame = studio.tick_to_frame(3 * PPQ);
        studio.finish_midi_take();
        assert_eq!(
            studio.project.tracks[0].clips.len(),
            1,
            "overdub edited target clip"
        );
        let ClipKind::Midi(clip) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected MIDI clip")
        };
        for (channel, expected) in [
            (1u8, vec![(120, 127), (240, 0)]),
            (2u8, vec![(60, 127), (300, 0)]),
        ] {
            let lane = clip
                .controllers
                .iter()
                .find(|lane| {
                    lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(channel)
                })
                .unwrap_or_else(|| {
                    panic!(
                        "channel {channel} sustain lane missing: {:?}",
                        clip.controllers
                    )
                });
            assert!(lane.start_at_first, "recorded timing mode lost");
            if !preload {
                assert!(
                    lane.points.iter().all(|point| point.time.ticks() > 0),
                    "new overdub lane emitted before its first recorded event: {:?}",
                    lane.points
                );
            }
            for (relative, raw) in expected {
                let tick = PPQ + relative;
                assert!(
                    lane.points.iter().any(|point| {
                        point.time.ticks() == tick
                            && ControllerTarget::Cc(64).to_raw(point.value) == raw
                    }),
                    "channel {channel} tick {tick} raw {raw} missing: {:?}",
                    lane.points
                );
            }
            assert!(
                lane.points.iter().all(|point| !(point.time.ticks() == 0
                    && ControllerTarget::Cc(64).to_raw(point.value) == 127)),
                "overdub sustain leaked to clip start: {:?}",
                lane.points
            );
        }
        assert!(
            clip.controllers.iter().all(|lane| lane
                .midi_channel
                .as_ref()
                .is_none_or(|channel| matches!(channel, 1 | 2))),
            "member lanes collapsed into another channel: {:?}",
            clip.controllers
        );
        let saved = daw_core::project_to_json(&studio.project, false).unwrap();
        let reopened = daw_core::load_project_bytes(&saved).unwrap();
        assert_eq!(reopened.project, studio.project);
        let events = studio.compiled_midi_events();
        let has = |channel: u8, want_tick: i64, raw: u8| {
            events.iter().any(|(frame, command)| {
                    *frame == studio.tick_to_frame(want_tick)
                        && matches!(
                            command,
                            daw_engine::EngineCommand::LiveMidi {
                                channel: event_channel,
                                message: daw_engine::live_plugin::LiveMidiMessage::ControlChange(64, value),
                                ..
                            } if *event_channel == channel && *value == raw
                        )
                })
        };
        assert!(
            has(1, PPQ + 120, 127),
            "channel 1 overdub missing from playback"
        );
        assert!(
            has(2, PPQ + 60, 127),
            "channel 2 overdub missing from playback"
        );
        assert!(!has(1, 0, 127) && !has(2, 0, 127));
        studio.selected_clip = Some(clip_id);
        let (bytes, _) = studio.midi_export_bytes(true).unwrap();
        let imported = daw_core::import_midi(&bytes).unwrap();
        for channel in [1u8, 2u8] {
            let track = imported
                .tracks
                .iter()
                .find(|track| track.channel == channel)
                .unwrap_or_else(|| panic!("export missing channel {channel}"));
            assert!(
                track.clip.controller(ControllerTarget::Cc(64)).is_some(),
                "SMF lost channel {channel} member sustain after overdub"
            );
        }
        assert!(
            imported
                .tracks
                .iter()
                .filter(|track| track.channel == 0)
                .all(|track| track.clip.controller(ControllerTarget::Cc(64)).is_none()),
            "overdub sustain leaked to master SMF channel"
        );
    }
}
