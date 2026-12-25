// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn brief201_midi_record_and_publication_reject_frozen_arrangement_target() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Session;
    let mut track = Track::new(1, "Frozen Keys", TrackKind::Midi);
    track.frozen = Some(daw_core::FrozenRender {
        path: "unused.wav".into(),
        frames: 1,
    });
    studio.project.tracks = vec![track];
    studio.selected_track = Some(1);
    let before = studio.project.clone();

    studio.start_midi_take(1);
    assert!(!studio.midi_take_present());
    let start_error = studio.error.take();

    let mut take = MidiTake::new(1, 0, studio.sample_rate, studio.project.tempo_map.clone());
    take.note_on(0, 60, 87, 0);
    studio.midi_take = Some(take);
    studio.playhead_frame = 24_000;
    studio.finish_midi_take();

    assert_eq!(studio.project, before);
    assert!(
        start_error
            .as_deref()
            .is_some_and(|error| error.starts_with("unfreeze"))
    );
    assert!(
        studio
            .error
            .as_deref()
            .is_some_and(|error| error.starts_with("unfreeze"))
    );
}

#[test]
fn overdub_uses_the_start_clip_and_project_tempo_map() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Overdub", Tempo::default());
    let mut track = Track::new(1, "Keys", TrackKind::Midi);
    let mut original = MidiClip::new(Vec::new());
    original
        .controller_mut(ControllerTarget::Cc(1))
        .set_point(12, 0.1, false);
    original.notes.push(MidiNote {
        expression: None,
        step: Default::default(),
        pitch: 48,
        velocity: 127,
        muted: false,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(90),
    });
    let clip_start = PPQ;
    track.clips.push(Clip {
        id: 2,
        start: MusicalTime::from_ticks(clip_start),
        duration: MusicalTime::from_ticks(2 * PPQ),
        kind: ClipKind::Midi(original),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    studio.project.tracks = vec![track];
    studio
        .project
        .tempo_map
        .insert(
            MusicalTime::from_ticks(2 * PPQ),
            Tempo::from_bpm(60.0).unwrap(),
        )
        .unwrap();
    assert_eq!(studio.midi_overdub_target(1, 2 * PPQ), None);
    studio.midi_overdub = true;
    assert_eq!(studio.midi_overdub_target(1, 3 * PPQ), None);
    let mut take = MidiTake::new(1, 48_000, 48_000, studio.project.tempo_map.clone());
    take.overdub_clip = studio.midi_overdub_target(1, take.start_tick);
    assert_eq!(take.overdub_clip, Some(2));
    take.note_on(0, 60, 87, 48_000);
    take.controller(ControllerTarget::Cc(1), 100, 72_000);
    studio.midi_take = Some(take);
    studio.playhead_frame = 144_000;
    studio.finish_midi_take();
    let track = &studio.project.tracks[0];
    assert_eq!(track.clips.len(), 1);
    let clip = &track.clips[0];
    assert_eq!(studio.selected_clip, Some(clip.id));
    assert_eq!(clip.duration.ticks(), 3 * PPQ);
    let ClipKind::Midi(midi) = &clip.kind else {
        panic!("expected MIDI");
    };
    assert_eq!(midi.notes.len(), 2);
    assert_eq!(midi.notes[0].pitch, 48);
    assert_eq!(midi.notes[1].start.ticks(), PPQ);
    assert_eq!(midi.notes[1].duration.ticks(), 2 * PPQ);
    assert_eq!(midi.notes[1].velocity, 87);
    let lane = midi.controller(ControllerTarget::Cc(1)).unwrap();
    assert_eq!(lane.points[0].time.ticks(), 12);
    assert_eq!(lane.points[1].time.ticks(), PPQ + PPQ / 2);
}

#[test]
fn lower_zone_capture_keeps_member_gestures_independent() {
    let mut take = MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default());
    take.mpe_enabled = true;
    take.member_expression(1, 0, 9000, 0);
    take.note_on(1, 60, 90, 0);
    take.note_on(2, 60, 91, 0);
    take.member_expression(1, 0, 10_000, 12_000);
    take.member_expression(1, 1, 65, 12_000);
    take.member_expression(1, 2, 85, 12_000);
    take.member_expression(2, 0, 7000, 12_000);
    take.note_off(1, 60, 24_000);
    take.note_off(2, 60, 24_000);
    let (_, clip, _) = take.finish(24_000);
    let a = clip
        .notes
        .iter()
        .find(|note| note.velocity == 90)
        .unwrap()
        .expression
        .as_ref()
        .unwrap();
    let b = clip
        .notes
        .iter()
        .find(|note| note.velocity == 91)
        .unwrap()
        .expression
        .as_ref()
        .unwrap();
    assert_eq!(a.channel, Some(1));
    assert_eq!(
        a.pitch.iter().map(|point| point.value).collect::<Vec<_>>(),
        [9000, 10_000]
    );
    assert_eq!(a.pressure.last().unwrap().value, 65);
    assert_eq!(a.timbre.last().unwrap().value, 85);
    assert_eq!(b.channel, Some(2));
    assert_eq!(
        b.pitch.iter().map(|point| point.value).collect::<Vec<_>>(),
        [8192, 7000]
    );
    assert_eq!(b.pressure[0].value, 0);
    assert_eq!(b.timbre[0].value, 64);
}

#[test]
fn poly_pressure_is_recorded_only_on_its_channel_and_pitch() {
    let mut take = MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default());
    take.mpe_enabled = true;
    take.note_on(1, 60, 90, 0);
    take.note_on(2, 60, 91, 0);
    take.poly_pressure(1, 60, 70, 12_000);
    take.poly_pressure(2, 60, 40, 12_000);
    take.poly_pressure(1, 61, 99, 12_000);
    take.note_off(1, 60, 24_000);
    take.note_off(2, 60, 24_000);
    let (_, clip, _) = take.finish(24_000);
    let first = clip
        .notes
        .iter()
        .find(|note| note.velocity == 90)
        .unwrap()
        .expression
        .as_ref()
        .unwrap();
    let second = clip
        .notes
        .iter()
        .find(|note| note.velocity == 91)
        .unwrap()
        .expression
        .as_ref()
        .unwrap();
    assert_eq!(first.channel, Some(1));
    assert_eq!(second.channel, Some(2));
    assert_eq!(
        first
            .pressure
            .iter()
            .map(|point| point.value)
            .collect::<Vec<_>>(),
        [0, 70]
    );
    assert_eq!(
        second
            .pressure
            .iter()
            .map(|point| point.value)
            .collect::<Vec<_>>(),
        [0, 40]
    );
    assert_eq!(first.pressure.last().unwrap().tick, PPQ / 2);
    assert_eq!(second.pressure.last().unwrap().tick, PPQ / 2);
}

#[test]
fn poly_pressure_requires_mpe_for_member_channels_but_keeps_channel_zero_expression() {
    let mut take = MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default());
    take.note_on(1, 60, 90, 0);
    take.note_on(0, 60, 91, 0);
    assert!(!take.poly_pressure(1, 60, 70, 12_000));
    assert!(take.poly_pressure(0, 60, 55, 12_000));
    assert!(!take.poly_pressure(2, 60, 40, 12_000));
    take.note_off(1, 60, 24_000);
    take.note_off(0, 60, 24_000);
    let (_, clip, _) = take.finish(24_000);
    let member = clip.notes.iter().find(|note| note.velocity == 90).unwrap();
    let master = clip.notes.iter().find(|note| note.velocity == 91).unwrap();
    assert!(
        member.expression.is_none(),
        "member capture needs the MPE opt-in"
    );
    let expression = master.expression.as_ref().unwrap();
    assert_eq!(expression.channel, None);
    assert_eq!(expression.pressure[0].value, 55);
    assert_eq!(expression.pressure[0].tick, PPQ / 2);
}

#[test]
fn recording_bounds_expression_curve_and_project_saves() {
    use daw_core::model::MAX_NOTE_EXPRESSION_POINTS;
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Bounded take", Tempo::default());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    studio.next_id = 10;
    let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
    take.mpe_enabled = true;
    take.note_on(1, 60, 100, 0);
    for index in 0..=MAX_NOTE_EXPRESSION_POINTS {
        let frame = (index as u64).saturating_mul(25);
        let value = if index % 2 == 0 { 0 } else { 16_383 };
        take.member_expression(1, 0, value, frame);
    }
    let end_frame = ((MAX_NOTE_EXPRESSION_POINTS + 1) as u64) * 25;
    take.note_off(1, 60, end_frame);
    studio.midi_take = Some(take);
    studio.playhead_frame = end_frame;
    studio.finish_midi_take();
    let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
        panic!("expected a MIDI clip")
    };
    let note = &midi.notes[0];
    let expression = note.expression.as_ref().unwrap();
    assert_eq!(expression.pitch.len(), MAX_NOTE_EXPRESSION_POINTS);
    assert!(
        expression
            .pitch
            .windows(2)
            .all(|pair| pair[0].tick < pair[1].tick)
    );
    assert!(
        expression
            .pitch
            .iter()
            .all(|point| point.tick <= note.duration.ticks())
    );
    assert!(
        daw_core::project_to_json(&studio.project, false).is_ok(),
        "bounded take must save"
    );
}

#[test]
fn midi_take_preserves_note_lengths_velocity_and_retrigger() {
    let mut take = MidiTake::new(9, 48_000, 48_000, daw_core::TempoMap::default());
    take.note_on(0, 60, 96, 48_000);
    take.note_off(0, 60, 72_000);
    take.note_on(0, 64, 80, 72_000);
    take.note_on(0, 64, 99, 84_000);
    let (track_id, clip, duration) = take.finish(96_000);
    let notes = clip.notes;
    assert_eq!(track_id, 9);
    assert_eq!(notes.len(), 3);
    assert_eq!(notes[0].pitch, 60);
    assert_eq!(notes[0].velocity, 96);
    assert_eq!(notes[0].start.ticks(), 0);
    assert_eq!(notes[0].duration.ticks(), 960);
    assert_eq!(notes[1].pitch, 64);
    assert_eq!(notes[1].duration.ticks(), 480);
    assert_eq!(notes[2].velocity, 99);
    assert_eq!(notes[2].start.ticks(), 1440);
    assert_eq!(duration, 1920);
}

#[test]
fn zero_length_and_held_notes_never_create_invalid_notes() {
    let mut take = MidiTake::new(1, 0, 44_100, daw_core::TempoMap::default());
    take.note_on(3, 73, 127, 0);
    let (_, clip, duration) = take.finish(0);
    let notes = clip.notes;
    assert_eq!(duration, 1);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].duration.ticks(), 1);
    let (_, empty, duration) = MidiTake::new(1, 0, 44_100, daw_core::TempoMap::default()).finish(0);
    assert!(empty.notes.is_empty() && empty.controllers.is_empty());
    assert_eq!(duration, 1);
}

#[test]
fn take_records_bend_mod_and_sustain_lanes_from_synthetic_input() {
    // 120 BPM at 48 kHz: 24 000 frames per beat.
    let mut take = MidiTake::new(4, 0, 48_000, daw_core::TempoMap::default());
    take.note_on(0, 60, 100, 0);
    take.controller(ControllerTarget::PitchBend, 8192, 0);
    take.controller(ControllerTarget::PitchBend, 12_288, 12_000);
    take.controller(ControllerTarget::PitchBend, 12_288, 13_000); // repeat dropped
    take.controller(ControllerTarget::PitchBend, 16_383, 24_000);
    take.controller(ControllerTarget::Cc(1), 64, 6_000);
    take.controller(ControllerTarget::Cc(64), 127, 0);
    take.controller(ControllerTarget::Cc(64), 0, 48_000);
    take.controller(ControllerTarget::Cc(101), 0, 0); // RPN setup is not a lane
    take.note_off(0, 60, 48_000);
    let (_, clip, _) = take.finish(48_000);
    let bend = clip.controller(ControllerTarget::PitchBend).unwrap();
    assert_eq!(
        bend.points
            .iter()
            .map(|p| p.time.ticks())
            .collect::<Vec<_>>(),
        vec![0, PPQ / 2, PPQ]
    );
    assert_eq!(
        ControllerTarget::PitchBend.to_raw(bend.value_at(PPQ / 2).unwrap()),
        12_288
    );
    let sustain = clip.controller(ControllerTarget::Cc(64)).unwrap();
    assert!(sustain.points.iter().all(|p| p.step));
    assert_eq!(sustain.points[1].time.ticks(), 2 * PPQ);
    assert!(clip.controller(ControllerTarget::Cc(1)).is_some());
    assert!(clip.controller(ControllerTarget::Cc(101)).is_none());
    assert_eq!(clip.notes.len(), 1);
}
