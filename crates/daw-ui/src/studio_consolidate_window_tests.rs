// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn merge_studio() -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    let source = studio.project.tracks[0].clips[0].clone();
    let mut second = source.clone();
    second.id = 8;
    second.start = MusicalTime::from_ticks(4 * PPQ);
    second.duration = MusicalTime::from_ticks(2 * PPQ);
    let ClipKind::Midi(midi) = &mut second.kind else {
        panic!("demo is MIDI")
    };
    midi.notes = vec![
        MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 72,
            velocity: 90,
            muted: false,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
        },
        // A trim hid this note past the clip's end; it must not reappear.
        MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 74,
            velocity: 90,
            muted: false,
            start: MusicalTime::from_ticks(3 * PPQ),
            duration: MusicalTime::from_ticks(PPQ),
        },
    ];
    studio.project.tracks[0].clips.push(second);
    studio.arrangement_selection = vec![2, 8];
    studio.selected_clip = Some(8);
    studio
}

#[test]
fn midi_consolidate_drops_notes_hidden_past_each_source_end() {
    let mut studio = merge_studio();
    studio.consolidate_midi_selection(1).unwrap();
    let merged = &studio.project.tracks[0].clips[0];
    let ClipKind::Midi(midi) = &merged.kind else {
        panic!("merged is MIDI")
    };
    assert!(
        midi.notes.iter().all(|note| note.pitch != 74),
        "the note after the second clip's window stays hidden"
    );
    assert!(
        midi.notes
            .iter()
            .any(|note| note.pitch == 72 && note.start.ticks() == 4 * PPQ)
    );
}

#[test]
fn midi_consolidate_keeps_the_controller_value_at_a_left_trimmed_start() {
    let mut studio = merge_studio();
    studio.project.tracks[0].clips.truncate(1);
    let midi = match &mut studio.project.tracks[0].clips[0].kind {
        ClipKind::Midi(midi) => midi,
        ClipKind::Audio(_) => panic!("demo is MIDI"),
    };
    let lane = midi.controller_mut(ControllerTarget::Cc(1));
    // Hidden points before tick 0 still set the value the clip starts at.
    lane.points.push(ControllerPoint {
        time: MusicalTime::from_ticks(-100),
        value: 0.2,
        step: false,
        discontinuity: false,
    });
    lane.points.push(ControllerPoint {
        time: MusicalTime::from_ticks(500),
        value: 0.8,
        step: false,
        discontinuity: false,
    });
    lane.sort();
    studio.arrangement_selection = vec![2];
    studio.selected_clip = Some(2);
    studio.consolidate_midi_selection(1).unwrap();
    let merged = &studio.project.tracks[0].clips[0];
    let ClipKind::Midi(midi) = &merged.kind else {
        panic!("merged is MIDI")
    };
    let lane = midi.controller(ControllerTarget::Cc(1)).unwrap();
    let start = lane.value_at(0).unwrap();
    assert!(
        (start - 0.3).abs() < 0.01,
        "the merged clip keeps the trimmed start value, got {start}"
    );
}

#[test]
fn midi_consolidate_keeps_imported_channel_and_lane_timing() {
    let mut studio = merge_studio();
    for clip in &mut studio.project.tracks[0].clips {
        let ClipKind::Midi(midi) = &mut clip.kind else {
            panic!("demo is MIDI")
        };
        midi.notes.clear();
        midi.midi_channel = Some(2);
        let lane = midi.controller_mut(ControllerTarget::PitchBend);
        lane.start_at_first = true;
        lane.set_point(290, ControllerTarget::PitchBend.from_raw(10_000), true);
    }
    if let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[1].kind {
        midi.midi_channel = Some(3);
    }
    let before = studio.project.clone();
    let error = studio.consolidate_midi_selection(1).unwrap_err();
    assert!(error.contains("same source channel"), "{error}");
    assert_eq!(studio.project, before, "channel mismatch mutates nothing");
    if let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[1].kind {
        midi.midi_channel = Some(2);
    }
    studio.consolidate_midi_selection(1).unwrap();
    let merged = &studio.project.tracks[0].clips[0];
    let ClipKind::Midi(midi) = &merged.kind else {
        panic!("merged is MIDI")
    };
    assert_eq!(midi.midi_channel, Some(2));
    let lane = midi.controller(ControllerTarget::PitchBend).unwrap();
    assert!(
        lane.start_at_first,
        "imported lane timing mode survived consolidation"
    );
    assert_eq!(lane.points.first().unwrap().time.ticks(), 290);
    let events = studio.compiled_midi_events();
    let at_290 = studio.tick_to_frame(290);
    let at_zero = studio.tick_to_frame(0);
    assert!(events.iter().any(|(at, command)| {
        *at == at_290
            && matches!(
                command,
                daw_engine::EngineCommand::LiveMidi {
                    channel: 2,
                    message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(10_000),
                    ..
                }
            )
    }));
    assert!(!events.iter().any(|(at, command)| {
        *at == at_zero
            && matches!(
                command,
                daw_engine::EngineCommand::LiveMidi {
                    message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(10_000),
                    ..
                }
            )
    }));
    studio.selected_track = Some(1);
    studio.selected_clip = Some(merged.id);
    let (bytes, _) = studio.midi_export_bytes(false).unwrap();
    let exported = daw_core::import_midi(&bytes).unwrap();
    let member = exported
        .tracks
        .iter()
        .find(|track| track.channel == 2)
        .expect("channel-2 exported track");
    let lane = member
        .clip
        .controller(ControllerTarget::PitchBend)
        .expect("exported imported bend lane");
    assert!(
        lane.points.iter().any(|point| point.time.ticks() == 290),
        "points {:?}, merged duration {}",
        lane.points,
        merged.duration.ticks()
    );
    assert!(!lane.points.iter().any(|point| {
        point.time.ticks() == 0 && ControllerTarget::PitchBend.to_raw(point.value) == 10_000
    }));
}

#[test]
fn midi_consolidate_preserves_internal_clip_controller_resets() {
    let mut studio = merge_studio();
    let first_duration = 4 * daw_core::PPQ;
    let second_duration = 2 * daw_core::PPQ;
    for (index, clip) in studio.project.tracks[0].clips.iter_mut().enumerate() {
        clip.start = MusicalTime::from_ticks(index as i64 * first_duration);
        clip.duration = MusicalTime::from_ticks(if index == 0 {
            first_duration
        } else {
            second_duration
        });
        let ClipKind::Midi(midi) = &mut clip.kind else {
            panic!("demo is MIDI")
        };
        midi.notes.clear();
        midi.midi_channel = Some(2);
        midi.controllers.clear();
    }
    let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
        panic!()
    };
    let first_bend = first.controller_mut(ControllerTarget::PitchBend);
    first_bend.start_at_first = true;
    first_bend.set_point(0, ControllerTarget::PitchBend.from_raw(12_288), true);
    let first_sustain = first.controller_mut(ControllerTarget::Cc(64));
    first_sustain.start_at_first = true;
    first_sustain.set_point(0, ControllerTarget::Cc(64).from_raw(127), true);
    let ClipKind::Midi(second) = &mut studio.project.tracks[0].clips[1].kind else {
        panic!()
    };
    let second_bend = second.controller_mut(ControllerTarget::PitchBend);
    second_bend.start_at_first = true;
    second_bend.set_point(290, ControllerTarget::PitchBend.from_raw(7_000), true);
    second.notes.push(daw_core::MidiNote {
        expression: None,
        step: Default::default(),
        pitch: 60,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(240),
        velocity: 100,
        muted: false,
    });
    let trajectory = |studio: &Studio| {
        let mut clips: Vec<_> = studio.project.tracks[0].clips.iter().collect();
        clips.sort_by_key(|clip| clip.start.ticks());
        let mut pitch = Vec::new();
        let mut sustain = Vec::new();
        for clip in clips {
            let ClipKind::Midi(midi) = &clip.kind else {
                continue;
            };
            for event in
                daw_core::clip_controller_events(&midi.controllers, clip.duration.ticks(), true)
            {
                let at = clip.start.ticks().saturating_add(event.tick);
                let target = match event.target {
                    ControllerTarget::PitchBend => &mut pitch,
                    ControllerTarget::Cc(64) => &mut sustain,
                    _ => continue,
                };
                if target.last().is_none_or(|&(_, raw)| raw != event.raw) {
                    target.push((at, event.raw));
                }
            }
        }
        (pitch, sustain)
    };
    let before = trajectory(&studio);
    assert_eq!(
        before.0,
        vec![
            (0, 12_288),
            (first_duration, 8192),
            (first_duration + 290, 7_000),
            (6 * daw_core::PPQ, 8192)
        ],
        "fixture begins with an internal clip-end reset"
    );
    assert_eq!(
        before.1,
        vec![(0, 127), (first_duration, 0)],
        "fixture begins with an internal sustain reset"
    );
    studio.arrangement_selection = vec![2, 8];
    studio.selected_clip = Some(8);
    studio.consolidate_midi_selection(1).unwrap();
    let after = trajectory(&studio);
    assert_eq!(
        after, before,
        "consolidation must preserve internal clip-end controller resets and holds"
    );
}

#[test]
fn midi_consolidate_preserves_authored_lane_ramps_and_holds_with_gaps() {
    let mut studio = merge_studio();
    // Give the second clip a gap after the first, with no controller lane
    // of its own so the authored lane's hold and reset must survive.
    let first_duration = 4 * daw_core::PPQ;
    studio.project.tracks[0].clips[0].start = MusicalTime::ZERO;
    studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(first_duration);
    studio.project.tracks[0].clips[1].start =
        MusicalTime::from_ticks(first_duration + 2 * daw_core::PPQ);
    studio.project.tracks[0].clips[1].duration = MusicalTime::from_ticks(2 * daw_core::PPQ);
    for clip in &mut studio.project.tracks[0].clips {
        let ClipKind::Midi(midi) = &mut clip.kind else {
            panic!("demo is MIDI")
        };
        midi.controllers.clear();
        midi.midi_channel = None;
    }
    {
        let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
            panic!("demo is MIDI")
        };
        first.notes.clear();
        let bend = first.controller_mut(ControllerTarget::PitchBend);
        bend.set_point(0, ControllerTarget::PitchBend.from_raw(6_000), false);
        bend.set_point(
            first_duration / 2,
            ControllerTarget::PitchBend.from_raw(10_000),
            false,
        );
    }
    if let ClipKind::Midi(second) = &mut studio.project.tracks[0].clips[1].kind {
        second.notes.clear();
    }
    let trajectory = |studio: &Studio| {
        let mut clips: Vec<_> = studio.project.tracks[0].clips.iter().collect();
        clips.sort_by_key(|clip| clip.start.ticks());
        let mut events = Vec::new();
        for clip in clips {
            let ClipKind::Midi(midi) = &clip.kind else {
                continue;
            };
            for event in
                daw_core::clip_controller_events(&midi.controllers, clip.duration.ticks(), true)
            {
                if event.target == ControllerTarget::PitchBend {
                    events.push((clip.start.ticks().saturating_add(event.tick), event.raw));
                }
            }
        }
        events
    };
    let before = trajectory(&studio);
    assert!(
        before
            .iter()
            .any(|&(tick, raw)| tick == first_duration && raw == 8192)
    );
    assert!(
        before.iter().any(|&(tick, raw)| tick >= first_duration / 2
            && tick < first_duration
            && raw == 10_000)
    );
    studio.arrangement_selection = vec![2, 8];
    studio.selected_clip = Some(8);
    studio.consolidate_midi_selection(1).unwrap();
    let after = trajectory(&studio);
    assert_eq!(
        after, before,
        "consolidation must preserve authored ramp samples and hold until the reset"
    );
    let ClipKind::Midi(merged) = &studio.project.tracks[0].clips[0].kind else {
        panic!("merged is MIDI")
    };
    let bend = merged.controller(ControllerTarget::PitchBend).unwrap();
    let mid = bend
        .value_at(first_duration / 2 + first_duration / 4)
        .unwrap();
    assert_eq!(
        ControllerTarget::PitchBend.to_raw(mid),
        10_000,
        "authored lane must hold after its last ramp point, not ramp toward reset"
    );
}

#[test]
fn midi_consolidate_preserves_a_touching_ramp_endpoint_before_reset() {
    let mut studio = merge_studio();
    let duration = 480;
    studio.project.tracks[0].clips[0].start = MusicalTime::ZERO;
    studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(duration);
    studio.project.tracks[0].clips[1].start = MusicalTime::from_ticks(duration);
    studio.project.tracks[0].clips[1].duration = MusicalTime::from_ticks(240);
    for clip in &mut studio.project.tracks[0].clips {
        let ClipKind::Midi(midi) = &mut clip.kind else {
            panic!("demo is MIDI")
        };
        midi.notes.clear();
        midi.controllers.clear();
        midi.midi_channel = None;
    }
    {
        let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
            panic!("demo is MIDI")
        };
        let bend = first.controller_mut(ControllerTarget::PitchBend);
        bend.set_point(0, ControllerTarget::PitchBend.from_raw(6_000), false);
        bend.set_point(
            duration,
            ControllerTarget::PitchBend.from_raw(10_000),
            false,
        );
    }
    let trajectory = |studio: &Studio| {
        let mut clips: Vec<_> = studio.project.tracks[0].clips.iter().collect();
        clips.sort_by_key(|clip| clip.start.ticks());
        let mut events = Vec::new();
        for clip in clips {
            let ClipKind::Midi(midi) = &clip.kind else {
                continue;
            };
            for event in
                daw_core::clip_controller_events(&midi.controllers, clip.duration.ticks(), true)
            {
                if event.target == ControllerTarget::PitchBend {
                    events.push((clip.start.ticks().saturating_add(event.tick), event.raw));
                }
            }
        }
        events
    };
    let before = trajectory(&studio);
    studio.arrangement_selection = vec![2, 8];
    studio.selected_clip = Some(8);
    studio.consolidate_midi_selection(1).unwrap();
    let after = trajectory(&studio);
    assert_eq!(
        after, before,
        "touching ramp endpoint and clip-end reset must keep exact densified events"
    );
}

#[test]
fn midi_consolidate_refuses_mismatched_groove_or_scale() {
    let mut studio = merge_studio();
    studio.project.tracks[0].clips[1].groove = Some(daw_core::groove::ClipGroove::new(
        daw_core::groove::GrooveTemplate::Swing16,
        60.0,
        1,
    ));
    let before = studio.project.clone();
    let error = studio.consolidate_midi_selection(1).unwrap_err();
    assert!(error.contains("same groove"), "{error}");
    assert_eq!(studio.project, before, "a rejected merge mutates nothing");
}

#[test]
fn moving_a_clip_into_an_overlap_enables_the_default_crossfade() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    let mut first = studio.project.tracks[0].clips[0].clone();
    first.id = 10;
    first.kind = ClipKind::Audio(daw_core::AudioClip::new("a.wav".into()));
    first.start = MusicalTime::ZERO;
    first.duration = MusicalTime::from_ticks(4 * PPQ);
    let mut second = first.clone();
    second.id = 11;
    second.start = MusicalTime::from_ticks(6 * PPQ);
    second.duration = MusicalTime::from_ticks(2 * PPQ);
    studio.project.tracks[0].clips = vec![first, second];
    // Neither legacy clip starts with a stored fade.
    assert_eq!(demo_crossfade(&studio, 10), None);
    assert_eq!(demo_crossfade(&studio, 11), None);
    studio.arrangement_selection = vec![11];
    studio.selected_clip = Some(11);
    studio.move_arrangement_selection(-3 * PPQ);
    assert_eq!(demo_crossfade(&studio, 10), None);
    assert_eq!(
        demo_crossfade(&studio, 11),
        Some(0),
        "the clip moved into the overlap gets the default whole-overlap fade"
    );

    // A legacy overlap untouched by the edit must keep the plain sum.
    studio.project.tracks[0].clips[1].start = MusicalTime::from_ticks(2 * PPQ);
    if let ClipKind::Audio(audio) = &mut studio.project.tracks[0].clips[1].kind {
        audio.crossfade_in_ms = None;
    }
    studio.enable_overlap_crossfades(&[]);
    assert_eq!(demo_crossfade(&studio, 11), None);
}

fn demo_crossfade(studio: &Studio, id: u64) -> Option<u32> {
    studio.project.tracks[0]
        .clips
        .iter()
        .find(|clip| clip.id == id)
        .and_then(|clip| match &clip.kind {
            ClipKind::Audio(audio) => audio.crossfade_in_ms,
            ClipKind::Midi(_) => None,
        })
}

#[test]
fn midi_consolidate_preserves_touching_non_resetting_cc_ramps() {
    for target in [ControllerTarget::Cc(7), ControllerTarget::Cc(10)] {
        let mut studio = merge_studio();
        let duration = 480;
        studio.project.tracks[0].clips[0].start = MusicalTime::ZERO;
        studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(duration);
        studio.project.tracks[0].clips[1].start = MusicalTime::from_ticks(duration);
        studio.project.tracks[0].clips[1].duration = MusicalTime::from_ticks(240);
        for clip in &mut studio.project.tracks[0].clips {
            let ClipKind::Midi(midi) = &mut clip.kind else {
                panic!("demo is MIDI")
            };
            midi.notes.clear();
            midi.controllers.clear();
            midi.midi_channel = None;
        }
        {
            let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
                panic!("demo is MIDI")
            };
            let lane = first.controller_mut(target);
            lane.set_point(0, target.from_raw(20), false);
            lane.set_point(duration, target.from_raw(100), false);
        }
        {
            let ClipKind::Midi(second) = &mut studio.project.tracks[0].clips[1].kind else {
                panic!("demo is MIDI")
            };
            second
                .controller_mut(target)
                .set_point(0, target.from_raw(40), false);
        }
        let trajectory = |studio: &Studio| {
            let mut clips: Vec<_> = studio.project.tracks[0].clips.iter().collect();
            clips.sort_by_key(|clip| clip.start.ticks());
            let mut events = Vec::new();
            for clip in clips {
                let ClipKind::Midi(midi) = &clip.kind else {
                    continue;
                };
                for event in
                    daw_core::clip_controller_events(&midi.controllers, clip.duration.ticks(), true)
                {
                    if event.target == target {
                        events.push((clip.start.ticks() + event.tick, event.raw));
                    }
                }
            }
            events
        };
        let before = trajectory(&studio);
        assert!(
            before.len() > 8,
            "expected a densified authored ramp, not a flat lane: {before:?}"
        );
        assert!(
            before
                .iter()
                .any(|&(tick, raw)| tick < duration && raw > target.to_raw(target.from_raw(50))),
            "authored ramp should rise toward 100 before the boundary: {before:?}"
        );
        studio.arrangement_selection = vec![2, 8];
        studio.selected_clip = Some(8);
        studio.consolidate_midi_selection(1).unwrap();
        let after = trajectory(&studio);
        assert_eq!(
            after, before,
            "consolidating touching non-resetting {target:?} ramps must preserve every earlier sampled value"
        );
        let ClipKind::Midi(merged) = &studio.project.tracks[0].clips[0].kind else {
            panic!("merged is MIDI")
        };
        let lane = merged.controller(target).expect("merged lane");
        assert_eq!(
            target.to_raw(lane.value_at(duration - 1).unwrap()),
            before
                .iter()
                .rfind(|&&(tick, _)| tick < duration)
                .map(|&(_, raw)| raw)
                .unwrap(),
            "the earlier ramp endpoint must stay held until the new clip's start value"
        );
    }
}
#[test]
fn midi_consolidate_materializes_expression_only_internal_resets() {
    use daw_core::model::{NoteExpression, NoteExpressionPoint};
    use daw_engine::live_plugin::LiveMidiMessage;
    for gap in [false, true] {
        let mut studio = merge_studio();
        let first_duration = 480;
        let second_duration = 240;
        let second_start = first_duration + if gap { 240 } else { 0 };
        studio.project.tracks[0].clips[0].start = MusicalTime::ZERO;
        studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(first_duration);
        studio.project.tracks[0].clips[1].start = MusicalTime::from_ticks(second_start);
        studio.project.tracks[0].clips[1].duration = MusicalTime::from_ticks(second_duration);
        for clip in &mut studio.project.tracks[0].clips {
            let ClipKind::Midi(midi) = &mut clip.kind else {
                panic!("demo is MIDI")
            };
            midi.controllers.clear();
            midi.notes.clear();
            midi.midi_channel = Some(2);
        }
        {
            let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
                panic!("demo is MIDI")
            };
            first.notes.push(daw_core::MidiNote {
                expression: Some(NoteExpression {
                    channel: Some(2),
                    pitch: vec![
                        NoteExpressionPoint {
                            tick: 0,
                            value: 12_288,
                        },
                        NoteExpressionPoint {
                            tick: first_duration,
                            value: 8192,
                        },
                    ],
                    timbre: vec![
                        NoteExpressionPoint {
                            tick: 0,
                            value: 110,
                        },
                        NoteExpressionPoint {
                            tick: first_duration,
                            value: 64,
                        },
                    ],
                    ..Default::default()
                }),
                step: Default::default(),
                pitch: 60,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(first_duration),
                velocity: 100,
                muted: false,
            });
        }
        {
            let ClipKind::Midi(second) = &mut studio.project.tracks[0].clips[1].kind else {
                panic!("demo is MIDI")
            };
            second.notes.push(daw_core::MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 64,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(second_duration),
                velocity: 100,
                muted: false,
            });
        }
        let trajectory = |studio: &Studio| {
            studio
                .compiled_midi_events()
                .into_iter()
                .filter_map(|(frame, command)| match command {
                    daw_engine::EngineCommand::LiveMidi {
                        channel: 2,
                        message,
                        ..
                    } => match message {
                        LiveMidiMessage::PitchBend(_) | LiveMidiMessage::ControlChange(74, _) => {
                            Some((frame, message))
                        }
                        _ => None,
                    },
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let before = trajectory(&studio);
        let boundary = studio.tick_to_frame(first_duration);
        assert!(
            before.iter().any(|&(frame, message)| {
                frame == boundary && message == LiveMidiMessage::PitchBend(8192)
            }) && before.iter().any(|&(frame, message)| {
                frame == boundary && message == LiveMidiMessage::ControlChange(74, 64)
            }),
            "fixture must reset expression at the first clip end: {before:?}"
        );
        studio.arrangement_selection = vec![2, 8];
        studio.selected_clip = Some(8);
        studio.consolidate_midi_selection(1).unwrap();
        let after = trajectory(&studio);
        assert_eq!(
            after, before,
            "consolidating expression-only clips must preserve internal resets (gap={gap})"
        );
    }
}

#[test]
fn midi_consolidate_preserves_member_cc74_ramps_for_touching_and_gapped_clips() {
    for gap in [false, true] {
        let mut studio = merge_studio();
        let first_duration = 480;
        let second_duration = 240;
        let second_start = first_duration + if gap { 240 } else { 0 };
        studio.project.tracks[0].clips[0].start = MusicalTime::ZERO;
        studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(first_duration);
        studio.project.tracks[0].clips[1].start = MusicalTime::from_ticks(second_start);
        studio.project.tracks[0].clips[1].duration = MusicalTime::from_ticks(second_duration);
        for clip in &mut studio.project.tracks[0].clips {
            let ClipKind::Midi(midi) = &mut clip.kind else {
                panic!("demo is MIDI")
            };
            midi.notes.clear();
            midi.controllers.clear();
            midi.midi_channel = Some(2);
        }
        {
            let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
                panic!("demo is MIDI")
            };
            let mut lane = ControllerLane::new(ControllerTarget::Cc(74));
            lane.midi_channel = Some(2);
            lane.start_at_first = true;
            lane.set_point(0, ControllerTarget::Cc(74).from_raw(64), false);
            lane.set_point(
                first_duration,
                ControllerTarget::Cc(74).from_raw(110),
                false,
            );
            first.controllers.push(lane);
        }
        let trajectory = |studio: &Studio| {
            studio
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
                .collect::<Vec<_>>()
        };
        let before = trajectory(&studio);
        assert!(
            before.iter().any(|&(_, value)| value >= 100),
            "fixture must ramp member CC74 upward: {before:?}"
        );
        studio.arrangement_selection = vec![2, 8];
        studio.selected_clip = Some(8);
        studio.consolidate_midi_selection(1).unwrap();
        let after = trajectory(&studio);
        assert_eq!(
            after, before,
            "consolidating member CC74 ramps must preserve the complete event stream (gap={gap})"
        );
    }
}
