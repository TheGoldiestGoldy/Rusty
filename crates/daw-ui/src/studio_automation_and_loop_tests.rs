// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn expression_channels_receive_the_track_pitch_bend_range() {
    let mut studio = Studio::with_sample_rate(48_000);
    let track = studio
        .project
        .tracks
        .iter_mut()
        .find(|track| track.kind == TrackKind::Midi)
        .unwrap();
    track.pitch_bend_range = 12;
    let clip = track
        .clips
        .iter_mut()
        .find(|clip| matches!(clip.kind, ClipKind::Midi(_)))
        .unwrap();
    let ClipKind::Midi(midi) = &mut clip.kind else {
        unreachable!()
    };
    midi.notes = vec![MidiNote {
        expression: Some(daw_core::model::NoteExpression {
            channel: Some(3),
            ..Default::default()
        }),
        step: Default::default(),
        pitch: 60,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        velocity: 100,
        muted: false,
    }];
    let commands = studio.pitch_bend_range_setup();
    for channel in [0, 3] {
        assert!(commands.iter().any(|command| matches!(command,
                EngineCommand::LiveMidi { channel: ch, message: LiveMidiMessage::ControlChange(6, 12), .. } if *ch == channel)));
    }
    assert!(!commands.iter().any(|command| matches!(
        command,
        EngineCommand::LiveMidi {
            channel: 2,
            message: LiveMidiMessage::ControlChange(6, 12),
            ..
        }
    )));
}

#[test]
fn mixer_updates_restore_disabled_lanes_and_leave_active_lanes_in_control() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    let track = &mut studio.project.tracks[0];
    let id = track.id;
    let node = Studio::track_midi_node(id).unwrap();
    track.volume = 0.7;
    track.pan = -0.3;
    studio.add_automation_lane(id, AutomationTarget::Volume);
    studio.add_automation_lane(id, AutomationTarget::Pan);
    studio.playing = true;
    studio.playback_view = View::Arrangement;
    let commands = |studio: &Studio| {
        studio.mixer_fader_commands().into_iter().filter(|command| {
            matches!(command, EngineCommand::RampGain { node: target, .. } | EngineCommand::SetPan { node: target, .. } if *target == node)
        }).collect::<Vec<_>>()
    };
    assert!(commands(&studio).is_empty());
    studio.schedule = studio.compiled_arrangement_schedule();
    assert!(!studio.volume_automation_ownership_changed());
    studio.project.track_mut(id).unwrap().muted = true;
    assert!(studio.volume_automation_ownership_changed());
    studio.schedule = studio.compiled_arrangement_schedule();
    assert!(!studio.volume_automation_ownership_changed());
    studio.project.track_mut(id).unwrap().muted = false;
    assert!(studio.volume_automation_ownership_changed());
    studio.schedule = studio.compiled_arrangement_schedule();
    assert!(!studio.volume_automation_ownership_changed());
    studio.apply_automation_edit(AutomationEdit::ToggleLane { track: id, lane: 0 });
    assert_eq!(
        commands(&studio),
        vec![EngineCommand::RampGain {
            node,
            target_gain: 0.7,
            duration_frames: 128
        }]
    );
    studio.apply_automation_edit(AutomationEdit::ToggleLane { track: id, lane: 1 });
    assert_eq!(
        commands(&studio),
        vec![
            EngineCommand::RampGain {
                node,
                target_gain: 0.7,
                duration_frames: 128
            },
            EngineCommand::SetPan { node, pan: -0.3 }
        ]
    );
}

#[test]
fn automation_compiles_to_one_curve_per_track_node_and_skips_muted_volume() {
    let mut studio = Studio::with_sample_rate(48_000);
    let midi = studio
        .project
        .tracks
        .iter()
        .find(|t| t.kind == TrackKind::Midi)
        .map(|t| t.id)
        .unwrap();
    studio.add_automation_lane(midi, AutomationTarget::Volume);
    studio.add_automation_lane(midi, AutomationTarget::Pan);
    // Adding the same target twice is ignored.
    studio.add_automation_lane(midi, AutomationTarget::Pan);
    let track = studio.project.track_mut(midi).unwrap();
    assert_eq!(track.automation.len(), 2);
    track.automation[0].set_point(MusicalTime::from_ticks(PPQ * 4), 0.25);
    let curves = studio.compiled_automation_curves();
    let node = Studio::track_midi_node(midi).unwrap();
    assert_eq!(curves.len(), 2);
    let gain = curves
        .iter()
        .find(|c| c.param == AutomationParam::Gain)
        .unwrap();
    assert_eq!(gain.node, node);
    assert_eq!(gain.points.len(), 2);
    assert_eq!(gain.points[1], (studio.tick_to_frame(PPQ * 4), 0.25));

    studio.project.track_mut(midi).unwrap().muted = true;
    let curves = studio.compiled_automation_curves();
    assert!(curves.iter().all(|c| c.param == AutomationParam::Pan));

    studio.project.track_mut(midi).unwrap().automation[1].enabled = false;
    assert!(studio.compiled_automation_curves().is_empty());
}

#[test]
fn loop_bracket_only_applies_to_arrangement_playback_without_a_take() {
    let mut studio = Studio::with_sample_rate(48_000);
    assert_eq!(studio.playback_loop_frames(), None);
    studio.toggle_arrangement_loop();
    let range = studio.project.arrangement_loop.unwrap();
    assert!(range.enabled);
    assert_eq!(
        range.end.ticks() - range.start.ticks(),
        4 * studio.bar_ticks()
    );
    let frames = studio.playback_loop_frames().unwrap();
    assert_eq!(frames.0, studio.tick_to_frame(range.start.ticks()));
    assert_eq!(studio.loop_label(), "01 → 05");
    assert!(matches!(
        studio.arrangement_loop_command(),
        EngineCommand::SetArrangementLoop { enabled: true, .. }
    ));
    studio.playback_view = View::Session;
    assert_eq!(studio.playback_loop_frames(), None);
    studio.playback_view = View::Arrangement;
    studio.toggle_arrangement_loop();
    assert!(!studio.project.arrangement_loop.unwrap().enabled);
    assert_eq!(studio.playback_loop_frames(), None);
    assert!(matches!(
        studio.arrangement_loop_command(),
        EngineCommand::SetArrangementLoop { enabled: false, .. }
    ));
}

#[test]
fn loop_and_automation_survive_save_and_reload() {
    let mut studio = Studio::with_sample_rate(48_000);
    let id = studio.project.tracks[0].id;
    studio.toggle_arrangement_loop();
    studio.add_automation_lane(id, AutomationTarget::Pan);
    let json = serde_json::to_string(&studio.project).unwrap();
    let back: Project = serde_json::from_str(&json).unwrap();
    assert_eq!(back, studio.project);
    // Projects saved before these features still load.
    let mut legacy: serde_json::Value = serde_json::from_str(&json).unwrap();
    legacy.as_object_mut().unwrap().remove("arrangement_loop");
    for track in legacy["tracks"].as_array_mut().unwrap() {
        track.as_object_mut().unwrap().remove("automation");
    }
    let old: Project = serde_json::from_value(legacy).unwrap();
    assert!(old.arrangement_loop.is_none());
    assert!(old.tracks.iter().all(|t| t.automation.is_empty()));
}

#[test]
fn automation_lane_value_mapping_round_trips() {
    let rect = Rect::from_min_size(Pos2::new(0.0, 100.0), Vec2::new(200.0, AUTOMATION_LANE_H));
    for target in [AutomationTarget::Volume, AutomationTarget::Pan] {
        let (lo, hi) = target.range();
        for value in [lo, (lo + hi) / 2.0, hi] {
            let y = automation_value_to_y(target, value, rect);
            assert!((automation_y_to_value(target, y, rect) - value).abs() < 1e-4);
        }
    }
    assert_eq!(
        automation_value_text(AutomationTarget::Volume, 1.0),
        "+0.0 DB"
    );
    assert_eq!(automation_value_text(AutomationTarget::Pan, -0.5), "50L");
    assert_eq!(automation_value_text(AutomationTarget::Pan, 0.0), "C");
}
