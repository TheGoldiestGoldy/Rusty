// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use daw_core::model::{NoteExpression, NoteExpressionPoint};

#[test]
fn consolidation_emits_boundary_reset_over_neutral_lane_with_nonneutral_note() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    let source = studio.project.tracks[0].clips[0].clone();
    let mut second = source.clone();
    second.id = 8;
    second.start = MusicalTime::from_ticks(480);
    second.duration = MusicalTime::from_ticks(240);
    studio.project.tracks[0].clips = vec![source, second];
    for clip in &mut studio.project.tracks[0].clips {
        let ClipKind::Midi(midi) = &mut clip.kind else {
            panic!("demo is MIDI")
        };
        midi.notes.clear();
        midi.controllers.clear();
        midi.midi_channel = None;
    }
    studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(480);
    {
        let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
            panic!("demo is MIDI")
        };
        let mut lane = ControllerLane::new(ControllerTarget::Cc(74));
        lane.midi_channel = Some(2);
        lane.start_at_first = false;
        lane.set_point(0, ControllerTarget::Cc(74).from_raw(64), false);
        first.controllers.push(lane);
        first.notes.push(MidiNote {
            expression: Some(NoteExpression {
                channel: Some(2),
                timbre: vec![NoteExpressionPoint {
                    tick: 0,
                    value: 110,
                }],
                ..Default::default()
            }),
            step: Default::default(),
            pitch: 60,
            start: MusicalTime::from_ticks(120),
            duration: MusicalTime::from_ticks(120),
            velocity: 100,
            muted: false,
        });
    }
    {
        let ClipKind::Midi(later) = &mut studio.project.tracks[0].clips[1].kind else {
            panic!("demo is MIDI")
        };
        let mut lane = ControllerLane::new(ControllerTarget::Cc(74));
        lane.midi_channel = Some(2);
        lane.start_at_first = false;
        lane.set_point(0, ControllerTarget::Cc(74).from_raw(64), false);
        later.controllers.push(lane);
        later.notes.push(MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 64,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(240),
            velocity: 100,
            muted: false,
        });
    }
    let trajectory = |studio: &Studio| {
        let mut values = studio
            .compiled_midi_events()
            .into_iter()
            .filter_map(|(frame, command)| match command {
                daw_engine::EngineCommand::LiveMidi {
                    channel: 2,
                    message: daw_engine::live_plugin::LiveMidiMessage::ControlChange(74, value),
                    ..
                } => Some((frame, value)),
                _ => None,
            })
            .collect::<Vec<_>>();
        values.dedup_by(|later, earlier| later.1 == earlier.1);
        values
    };
    let before = trajectory(&studio);
    assert!(
        before.iter().any(|&(_, value)| value == 110),
        "fixture must emit the nonneutral note timbre: {before:?}"
    );
    studio.arrangement_selection = vec![2, 8];
    studio.selected_clip = Some(8);
    studio.consolidate_midi_selection(1).unwrap();
    let after = trajectory(&studio);
    assert_eq!(
        after, before,
        "boundary reset must survive neutral authored lane dedup and nonneutral note"
    );
}

#[test]
fn consolidation_boundary_reset_preserves_following_second_clip_ramp() {
    use daw_core::model::{NoteExpression, NoteExpressionPoint};
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    let source = studio.project.tracks[0].clips[0].clone();
    let mut second = source.clone();
    second.id = 8;
    second.start = MusicalTime::from_ticks(480);
    second.duration = MusicalTime::from_ticks(240);
    studio.project.tracks[0].clips = vec![source, second];
    for clip in &mut studio.project.tracks[0].clips {
        let ClipKind::Midi(midi) = &mut clip.kind else {
            panic!("demo is MIDI")
        };
        midi.notes.clear();
        midi.controllers.clear();
        midi.midi_channel = None;
    }
    studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(480);
    {
        let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
            panic!("demo is MIDI")
        };
        let mut lane = ControllerLane::new(ControllerTarget::Cc(74));
        lane.midi_channel = Some(2);
        lane.start_at_first = false;
        lane.set_point(0, ControllerTarget::Cc(74).from_raw(64), false);
        first.controllers.push(lane);
        first.notes.push(MidiNote {
            expression: Some(NoteExpression {
                channel: Some(2),
                timbre: vec![NoteExpressionPoint {
                    tick: 0,
                    value: 110,
                }],
                ..Default::default()
            }),
            step: Default::default(),
            pitch: 60,
            start: MusicalTime::from_ticks(120),
            duration: MusicalTime::from_ticks(120),
            velocity: 100,
            muted: false,
        });
    }
    {
        let ClipKind::Midi(later) = &mut studio.project.tracks[0].clips[1].kind else {
            panic!("demo is MIDI")
        };
        let mut lane = ControllerLane::new(ControllerTarget::Cc(74));
        lane.midi_channel = Some(2);
        lane.start_at_first = false;
        lane.set_point(0, ControllerTarget::Cc(74).from_raw(64), false);
        lane.set_point(120, ControllerTarget::Cc(74).from_raw(100), false);
        later.controllers.push(lane);
        later.notes.push(MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 64,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(240),
            velocity: 100,
            muted: false,
        });
    }
    let trajectory = |studio: &Studio| {
        let mut values = studio
            .compiled_midi_events()
            .into_iter()
            .filter_map(|(frame, command)| match command {
                daw_engine::EngineCommand::LiveMidi {
                    channel: 2,
                    message: daw_engine::live_plugin::LiveMidiMessage::ControlChange(74, value),
                    ..
                } => Some((frame, value)),
                _ => None,
            })
            .collect::<Vec<_>>();
        values.dedup_by(|later, earlier| later.1 == earlier.1);
        values
    };
    let before = trajectory(&studio);
    assert!(
        before.iter().any(|&(_, value)| value == 110),
        "fixture must emit the nonneutral note timbre: {before:?}"
    );
    studio.arrangement_selection = vec![2, 8];
    studio.selected_clip = Some(8);
    studio.consolidate_midi_selection(1).unwrap();
    let after = trajectory(&studio);
    assert_eq!(
        after, before,
        "boundary reset must not step the incoming start point and suppress the following ramp"
    );
    let boundary = studio.tick_to_frame(480);
    let ramp_end = studio.tick_to_frame(600);
    assert!(
        after.iter().any(|&(frame, value)| {
            frame >= boundary && frame < ramp_end && value > 64 && value < 100
        }),
        "second clip CC74 ramp missing after boundary reset: {after:?}"
    );
}
