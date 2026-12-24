// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn wrapped_session_overdub_restoration_steps_from_existing_unstepped_hold() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("slot restoration", Tempo::from_bpm(120.0).unwrap());
    studio.project.session = Some(daw_core::Session::default());
    let mut track = Track::new(1, "record", TrackKind::Midi);
    track.armed = true;
    studio.project.tracks.push(track);
    studio.view = View::Session;
    studio.next_id = 10;
    studio.history = ProjectHistory::new(&studio.project);
    studio.session_append_midi(1, 1);
    let id = studio.project.tracks[0].session_slots[&1].id;
    {
        let clip = studio.project.tracks[0].session_slots.get_mut(&1).unwrap();
        clip.duration = MusicalTime::from_ticks(1920);
        let ClipKind::Midi(existing) = &mut clip.kind else {
            panic!("expected MIDI slot")
        };
        existing.notes.clear();
        existing.controllers.clear();
        let mut lane = ControllerLane::new(ControllerTarget::Cc(11));
        lane.midi_channel = Some(1);
        lane.start_at_first = false;
        lane.set_point(0, ControllerTarget::Cc(11).from_raw(0), false);
        existing.controllers.push(lane);
    }
    let mut incoming = MidiClip::new(Vec::new());
    let mut lane = ControllerLane::new(ControllerTarget::Cc(11));
    lane.midi_channel = Some(1);
    lane.start_at_first = true;
    lane.set_point_with_discontinuity(0, ControllerTarget::Cc(11).from_raw(127), true, true);
    incoming.controllers.push(lane);
    studio.finish_session_midi_take(
        SessionRecordTarget {
            track: 1,
            scene: 1,
            overdub: Some(id),
            bars: None,
        },
        incoming,
        1920,
        480,
    );
    let ClipKind::Midi(merged) = &studio.project.tracks[0].session_slots[&1].kind else {
        panic!("expected MIDI slot")
    };
    let lane = merged
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
        .expect("merged expression lane");
    let events = daw_core::clip_controller_events(std::slice::from_ref(lane), 1920, false);
    assert!(
        events
            .iter()
            .filter(|event| event.tick < 480)
            .all(|event| event.raw == 0),
        "phase-wrapped restoration must not ramp toward 127 early: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| event.tick == 480 && event.raw == 127),
        "phase-wrapped restoration missing at tick 480: {events:?}"
    );
}

#[test]
fn wrapped_session_overdub_replacing_the_first_breakpoint_keeps_the_authored_hold() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("slot overdub", Tempo::from_bpm(120.0).unwrap());
    studio.project.session = Some(daw_core::Session::default());
    let mut track = Track::new(1, "record", TrackKind::Midi);
    track.armed = true;
    studio.project.tracks.push(track);
    studio.view = View::Session;
    studio.next_id = 10;
    studio.history = ProjectHistory::new(&studio.project);
    studio.session_append_midi(1, 1);
    let id = studio.project.tracks[0].session_slots[&1].id;
    {
        let clip = studio.project.tracks[0].session_slots.get_mut(&1).unwrap();
        clip.duration = MusicalTime::from_ticks(1920);
        let ClipKind::Midi(existing) = &mut clip.kind else {
            panic!("expected MIDI slot")
        };
        existing.notes.clear();
        existing.controllers.clear();
        let mut lane = ControllerLane::new(ControllerTarget::Cc(64));
        lane.midi_channel = Some(1);
        lane.start_at_first = false;
        lane.set_point(960, ControllerTarget::Cc(64).from_raw(0), true);
        existing.controllers.push(lane);
    }
    let mut incoming = MidiClip::new(Vec::new());
    let mut lane = ControllerLane::new(ControllerTarget::Cc(64));
    lane.midi_channel = Some(1);
    lane.start_at_first = true;
    lane.set_point(480, ControllerTarget::Cc(64).from_raw(127), true);
    incoming.controllers.push(lane);
    // Phase 480 maps the incoming point exactly onto the existing first
    // breakpoint at tick 960.
    studio.finish_session_midi_take(
        SessionRecordTarget {
            track: 1,
            scene: 1,
            overdub: Some(id),
            bars: None,
        },
        incoming,
        1920,
        480,
    );
    let ClipKind::Midi(merged) = &studio.project.tracks[0].session_slots[&1].kind else {
        panic!("expected MIDI slot")
    };
    let lane = merged
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
        .expect("merged sustain lane");
    let events = daw_core::clip_controller_events(std::slice::from_ref(lane), 1920, false);
    assert!(
        events.iter().any(|event| event.tick == 0 && event.raw == 0),
        "wrapped equal-tick overdub must keep the authored hold: {events:?}"
    );
    assert!(
        events
            .iter()
            .all(|event| event.tick >= 960 || event.raw == 0),
        "wrapped replacement leaked before tick 960: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| event.tick == 960 && event.raw == 127),
        "wrapped replacement at tick 960 missing: {events:?}"
    );
}

#[test]
fn session_overdub_keeps_legitimate_ramp_before_stepped_hold() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("slot ramp", Tempo::from_bpm(120.0).unwrap());
    studio.project.session = Some(daw_core::Session::default());
    let mut track = Track::new(1, "record", TrackKind::Midi);
    track.armed = true;
    studio.project.tracks.push(track);
    studio.view = View::Session;
    studio.next_id = 10;
    studio.history = ProjectHistory::new(&studio.project);
    studio.session_append_midi(1, 1);
    let id = studio.project.tracks[0].session_slots[&1].id;
    {
        let clip = studio.project.tracks[0].session_slots.get_mut(&1).unwrap();
        clip.duration = MusicalTime::from_ticks(1920);
        let ClipKind::Midi(existing) = &mut clip.kind else {
            panic!("expected MIDI slot")
        };
        existing.notes.clear();
        existing.controllers.clear();
    }
    let mut incoming = MidiClip::new(Vec::new());
    let mut lane = ControllerLane::new(ControllerTarget::Cc(11));
    lane.midi_channel = Some(1);
    lane.start_at_first = true;
    lane.set_point(0, ControllerTarget::Cc(11).from_raw(20), false);
    lane.set_point(240, ControllerTarget::Cc(11).from_raw(100), true);
    lane.set_point(480, ControllerTarget::Cc(11).from_raw(127), true);
    incoming.controllers.push(lane);
    studio.finish_session_midi_take(
        SessionRecordTarget {
            track: 1,
            scene: 1,
            overdub: Some(id),
            bars: None,
        },
        incoming,
        1920,
        0,
    );
    let ClipKind::Midi(merged) = &studio.project.tracks[0].session_slots[&1].kind else {
        panic!("expected MIDI slot")
    };
    let lane = merged
        .controllers
        .iter()
        .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
        .expect("merged expression lane");
    let raw_at = |tick: i64| ControllerTarget::Cc(11).to_raw(lane.value_at(tick).unwrap());
    let midpoint = raw_at(120);
    assert!(
        midpoint > 20 && midpoint < 100,
        "session overdub replaced a legitimate ramp with a hold: {midpoint} {:?}",
        lane.points
    );
    assert_eq!(raw_at(240), 100);
    assert_eq!(raw_at(479), 100);
    assert_eq!(raw_at(480), 127);
}
