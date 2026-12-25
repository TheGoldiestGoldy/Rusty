// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn selection(track: u64, clip: u64, note: Option<usize>) -> EditorSelection {
    let piano_note = note.map(|index| PianoNoteId { clip, index });
    EditorSelection {
        track: Some(track),
        clip: Some(clip),
        piano_note,
        piano_notes: piano_note.into_iter().collect(),
        piano_span: None,
        piano_note_owned: false,
        clips: vec![clip],
    }
}

#[test]
fn finishing_clip_notes_keeps_unrelated_edit_pending() {
    let mut project = Project::new("Separate note gesture", Tempo::default());
    let mut track = Track::new(1, "Drums", TrackKind::Midi);
    track.clips.push(Clip {
        id: 2,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 60,
            velocity: 60,
            muted: false,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
        }])),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    project.tracks.push(track);
    let initial = project.clone();
    let mut history = ProjectHistory::new(&project);
    let selected = selection(1, 2, Some(0));
    history.observe(&mut project, selected.clone(), false);
    project.tracks[0].name.push_str(" editing");
    history.observe(&mut project, selected.clone(), true);
    let before = history.last.clone();
    let ClipKind::Midi(midi) = &mut project.tracks[0].clips[0].kind else {
        unreachable!()
    };
    midi.notes[0].velocity = 96;
    history.observe(&mut project, selected.clone(), true);
    let after = history.last.clone();
    history.note_piano_edit(
        before,
        after,
        selected.clone(),
        selected.clone(),
        BTreeMap::from([(2, false)]),
    );
    history.finish_piano_edits(&BTreeSet::from([2])).unwrap();
    assert_eq!(history.undo_len(), 1);
    assert!(history.pending.is_some());
    history.observe(&mut project, selected.clone(), false);
    assert_eq!(history.undo_len(), 2);
    history.undo(&mut project, selected.clone());
    assert_eq!(project.tracks[0].name, "Drums");
    let ClipKind::Midi(midi) = &project.tracks[0].clips[0].kind else {
        unreachable!()
    };
    assert_eq!(midi.notes[0].velocity, 96);
    history.undo(&mut project, selected.clone());
    assert_eq!(project, initial);
    history.redo(&mut project, selected.clone());
    history.redo(&mut project, selected);
    let ClipKind::Midi(midi) = &project.tracks[0].clips[0].kind else {
        unreachable!()
    };
    assert_eq!(midi.notes[0].velocity, 96);
    assert_eq!(project.tracks[0].name, "Drums editing");
}

#[test]
fn conflicting_multi_clip_predecessor_cannot_partially_project_history() {
    let mut project = Studio::demo_project();
    let mut history = ProjectHistory::new(&project);
    let selected = selection(1, 2, Some(0));
    project.tracks[0].name.push_str(" editing");
    history.observe(&mut project, selected.clone(), true);
    let baseline = history.pending.as_ref().unwrap().project.clone();

    let ClipKind::Midi(second) = &mut project.tracks[1].clips[0].kind else {
        unreachable!()
    };
    second.notes[0].velocity = 91;
    history.observe(&mut project, selected.clone(), true);
    let before = history.last.clone();

    let ClipKind::Midi(first) = &mut project.tracks[0].clips[0].kind else {
        unreachable!()
    };
    first.notes[0].velocity = 88;
    let ClipKind::Midi(second) = &mut project.tracks[1].clips[0].kind else {
        unreachable!()
    };
    second.notes[0].velocity = 99;
    history.observe(&mut project, selected.clone(), true);
    history.note_piano_edit(
        before,
        history.last.clone(),
        selected.clone(),
        selected,
        BTreeMap::from([(2, false), (4, false)]),
    );

    assert!(history.finish_piano_edits(&BTreeSet::from([2])).is_err());
    assert!(history.pending.as_ref().unwrap().project.same_as(&baseline));
    assert_eq!(history.undo_len(), 0);
    assert_eq!(history.pending_piano_notes.len(), 1);
    assert_eq!(
        match &project.tracks[0].clips[0].kind {
            ClipKind::Midi(midi) => midi.notes[0].velocity,
            _ => unreachable!(),
        },
        88
    );
}

#[test]
fn later_other_clip_edit_remains_pending_until_its_step() {
    let mut project = Studio::demo_project();
    let initial = project.clone();
    let mut history = ProjectHistory::new(&project);
    let selected = selection(1, 2, Some(0));
    project.tracks[0].name.push_str(" editing");
    history.observe(&mut project, selected.clone(), true);

    let before = history.last.clone();
    for track in &mut project.tracks[..2] {
        let ClipKind::Midi(midi) = &mut track.clips[0].kind else {
            unreachable!()
        };
        midi.notes[0].velocity = 88;
    }
    history.observe(&mut project, selected.clone(), true);
    history.note_piano_edit(
        before,
        history.last.clone(),
        selected.clone(),
        selected.clone(),
        BTreeMap::from([(2, false), (4, false)]),
    );

    let before = history.last.clone();
    let ClipKind::Midi(midi) = &mut project.tracks[1].clips[0].kind else {
        unreachable!()
    };
    midi.notes[0].velocity = 99;
    history.observe(&mut project, selected.clone(), true);
    history.note_piano_edit(
        before,
        history.last.clone(),
        selected.clone(),
        selected.clone(),
        BTreeMap::from([(4, false)]),
    );

    history.finish_piano_edits(&BTreeSet::from([2])).unwrap();
    assert_eq!(history.undo_len(), 1);
    assert_eq!(history.pending_piano_notes.len(), 1);
    let before = history.last.clone();
    let ClipKind::Midi(midi) = &mut project.tracks[0].clips[0].kind else {
        unreachable!()
    };
    midi.notes[0].velocity = 77;
    history.finish_step_note_stroke(
        &mut project,
        1,
        2,
        &before,
        selected.clone(),
        selected.clone(),
    );
    assert_eq!(history.undo_len(), 2);

    history.finish_piano_edits(&BTreeSet::from([4])).unwrap();
    assert_eq!(history.undo_len(), 3);
    assert!(history.pending_piano_notes.is_empty());
    let before = history.last.clone();
    let ClipKind::Midi(midi) = &mut project.tracks[1].clips[0].kind else {
        unreachable!()
    };
    midi.notes[0].velocity = 66;
    history.finish_step_note_stroke(
        &mut project,
        3,
        4,
        &before,
        selected.clone(),
        selected.clone(),
    );
    assert_eq!(history.undo_len(), 4);
    history.observe(&mut project, selected.clone(), false);
    assert_eq!(history.undo_len(), 5);
    let final_project = project.clone();

    let velocities = |project: &Project| {
        std::array::from_fn::<_, 2, _>(|index| {
            let ClipKind::Midi(midi) = &project.tracks[index].clips[0].kind else {
                unreachable!()
            };
            midi.notes[0].velocity
        })
    };
    for expected in [[77, 66], [77, 99], [77, 88], [88, 88], velocities(&initial)] {
        history.undo(&mut project, selected.clone());
        assert_eq!(velocities(&project), expected);
        assert_eq!(project.tracks[0].name, initial.tracks[0].name);
    }
    assert_eq!(project, initial);
    for _ in 0..5 {
        history.redo(&mut project, selected.clone());
    }
    assert_eq!(project, final_project);
}

#[test]
fn clip_duration_predecessor_and_step_stroke_keep_pending_text_separate() {
    let mut studio = Studio::with_sample_rate(48_000);
    let initial = studio.project.clone();
    let selected = studio.editor_selection();
    studio.project.tracks[0].name.push_str(" editing");
    studio
        .history
        .observe(&mut studio.project, selected.clone(), true);

    studio.begin_structural_edit();
    studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(9 * PPQ);
    studio.finish_structural_edit();
    assert_eq!(studio.history.undo_len(), 1);
    assert!(studio.finish_conflicting_note_gestures(2));

    let before = studio.history.last.clone();
    let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[0].kind else {
        unreachable!()
    };
    midi.notes[0].velocity = 91;
    studio.history.finish_step_note_stroke(
        &mut studio.project,
        1,
        2,
        &before,
        selected.clone(),
        selected.clone(),
    );
    assert_eq!(studio.history.undo_len(), 2);
    studio
        .history
        .observe(&mut studio.project, selected.clone(), false);
    assert_eq!(studio.history.undo_len(), 3);

    studio.history.undo(&mut studio.project, selected.clone());
    assert_eq!(studio.project.tracks[0].name, initial.tracks[0].name);
    assert_eq!(studio.project.tracks[0].clips[0].duration.ticks(), 9 * PPQ);
    studio.history.undo(&mut studio.project, selected.clone());
    assert_eq!(
        match &studio.project.tracks[0].clips[0].kind {
            ClipKind::Midi(midi) => midi.notes[0].velocity,
            _ => unreachable!(),
        },
        100
    );
    studio.history.undo(&mut studio.project, selected.clone());
    assert_eq!(studio.project, initial);
    for _ in 0..3 {
        studio.history.redo(&mut studio.project, selected.clone());
    }
    assert_eq!(studio.project.tracks[0].clips[0].duration.ticks(), 9 * PPQ);
    assert!(studio.project.tracks[0].name.ends_with(" editing"));
}

#[test]
fn a_structural_edit_that_cannot_be_separated_says_so() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks[0].name.push_str(" editing");
    let selected = studio.editor_selection();
    studio.history.observe(&mut studio.project, selected, true);
    studio.begin_structural_edit();
    studio.project.tracks.swap(0, 1);
    studio.finish_structural_edit();
    assert!(
        studio.status.contains("shares one undo step"),
        "{}",
        studio.status
    );
}

#[test]
fn dynamics_history_restores_insert_key_lookahead_and_bypass() {
    let mut project = Project::new("Gate history", Tempo::default());
    project.tracks.push(Track::new(1, "Pad", TrackKind::Audio));
    project.tracks.push(Track::new(2, "Key", TrackKind::Audio));
    let mut history = ProjectHistory::new(&project);
    let mut states = vec![project.clone()];
    for edit in 0..4 {
        match edit {
            0 => project.tracks[0]
                .effects
                .push(BuiltinEffect::new(BuiltinEffectKind::Gate)),
            1 => project.tracks[0].effects[0].sidechain = Some(daw_core::SidechainConfig::new(2)),
            2 => project.tracks[0].effects[0].dynamics.gate_lookahead = 5.,
            _ => project.tracks[0].effects[0].enabled = false,
        }
        history.observe(&mut project, EditorSelection::default(), false);
        states.push(project.clone());
    }
    for state in states[..4].iter().rev() {
        history
            .undo(&mut project, EditorSelection::default())
            .unwrap();
        assert_eq!(&project, state);
    }
    for state in &states[1..] {
        history
            .redo(&mut project, EditorSelection::default())
            .unwrap();
        assert_eq!(&project, state);
    }
}

#[test]
fn undo_redo_and_drag_coalescing() {
    let mut project = Project::new("Track History", Tempo::from_bpm(120.0).unwrap());
    project
        .tracks
        .push(Track::new(1, "Vocals", TrackKind::Audio));
    let mut history = ProjectHistory::new(&project);
    let unchanged = EditorSelection::default();
    for value in [0.5, 0.6, 0.7, 0.8, 0.9] {
        project.tracks[0].volume = value;
        history.observe(&mut project, unchanged.clone(), true);
    }
    assert!(history.can_undo());
    assert_eq!(
        history.undo_len(),
        0,
        "drag should not create many undo entries"
    );
    history.observe(&mut project, unchanged.clone(), false);
    assert_eq!(history.undo_len(), 1);
    assert!(history.undo(&mut project, unchanged.clone()).is_some());
    assert!((project.tracks[0].volume - 1.0).abs() < 0.0001);
    assert!(history.can_redo());
    assert!(history.redo(&mut project, unchanged.clone()).is_some());
    assert!((project.tracks[0].volume - 0.9).abs() < 0.0001);
    project.tracks[0].name = "New singer".into();
    history.observe(&mut project, unchanged.clone(), false);
    assert!(!history.can_redo(), "new edit must invalidate redo history");
}

#[test]
fn undo_restores_the_selection_recorded_before_the_edit() {
    let mut project = Project::new("Selection", Tempo::default());
    let mut track = Track::new(1, "Lead", TrackKind::Midi);
    track.clips.push(Clip {
        id: 2,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Midi(MidiClip {
            notes: vec![MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 60,
                velocity: 100,
                muted: false,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
            }],
            ..Default::default()
        }),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    project.tracks.push(track);
    let mut history = ProjectHistory::new(&project);
    let before = selection(1, 2, Some(0));
    // A normal frame records the pre-edit selection before the gesture.
    history.observe(&mut project, before.clone(), false);
    project.tracks[0].clips[0].duration = MusicalTime::from_ticks(PPQ * 2);
    let after = selection(1, 2, Some(0));
    history.observe(&mut project, after.clone(), false);
    let restored = history.undo(&mut project, after.clone()).unwrap();
    assert_eq!(restored, before);
    assert_eq!(restored.clip, Some(2));
    let redone = history.redo(&mut project, before).unwrap();
    assert_eq!(redone, after);
}

#[test]
fn selection_only_changes_do_not_create_history_entries() {
    let mut project = Project::new("No edits", Tempo::default());
    let mut history = ProjectHistory::new(&project);
    history.observe(&mut project, selection(9, 9, Some(3)), false);
    history.observe(&mut project, selection(10, 11, None), false);
    assert_eq!(history.undo_len(), 0);
    assert!(!history.can_undo());
}

#[test]
fn multi_step_operations_create_one_entry_per_committed_step() {
    let mut project = Project::new("Steps", Tempo::default());
    project.tracks.push(Track::new(1, "A", TrackKind::Midi));
    let mut history = ProjectHistory::new(&project);
    let nothing = EditorSelection::default();
    project.tracks.push(Track::new(2, "B", TrackKind::Midi));
    history.observe(&mut project, nothing.clone(), false);
    project.tracks.push(Track::new(3, "C", TrackKind::Midi));
    history.observe(&mut project, nothing.clone(), false);
    assert_eq!(history.undo_len(), 2);
    history.undo(&mut project, nothing.clone());
    assert_eq!(project.tracks.len(), 2);
    history.undo(&mut project, nothing.clone());
    assert_eq!(project.tracks.len(), 1);
}

#[test]
fn history_is_bounded_by_memory_not_by_count() {
    let mut project = Project::new("Bounded", Tempo::default());
    project.tracks.push(Track::new(1, "A", TrackKind::Midi));
    let mut history = ProjectHistory::new(&project);
    let nothing = EditorSelection::default();
    for value in 0..200 {
        project.tracks[0].volume = value as f32 / 1000.0;
        history.observe(&mut project, nothing.clone(), false);
    }
    assert_eq!(history.undo_len(), 200, "64 was the old count limit");
    history.memory_limit = history.bytes / 2;
    project.tracks[0].volume = 0.9;
    history.observe(&mut project, nothing.clone(), false);
    assert!(history.bytes <= history.memory_limit);
    assert!(history.undo_len() < 120);
}

#[test]
fn restoring_a_stale_selection_falls_back_to_real_objects() {
    // The validation rule lives in Studio; this captures the contract used
    // by restore_editor_selection without constructing a full audio Studio.
    let project = Project::new("Fallback", Tempo::default());
    let stale = EditorSelection {
        track: Some(99),
        clip: Some(98),
        piano_note: Some(PianoNoteId { clip: 98, index: 7 }),
        clips: vec![98],
        ..Default::default()
    };
    let track = stale
        .track
        .filter(|id| project.tracks.iter().any(|t| t.id == *id))
        .or_else(|| project.tracks.first().map(|t| t.id));
    let clip = stale.clip.filter(|id| {
        project
            .tracks
            .iter()
            .any(|t| t.all_clips().any(|c| c.id == *id))
    });
    assert_eq!(track, None);
    assert_eq!(clip, None);
}

#[test]
fn every_committed_step_gets_a_readable_label() {
    let mut project = Project::new("Labelled", Tempo::from_bpm(120.0).unwrap());
    let mut track = Track::new(1, "Lead", TrackKind::Midi);
    track.clips.push(Clip {
        id: 2,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Midi(MidiClip::new(vec![
            MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 60,
                velocity: 100,
                muted: false,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
            },
            MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 64,
                velocity: 100,
                muted: false,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
            },
            MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 67,
                velocity: 100,
                muted: false,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
            },
        ])),
        scale_override: None,
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
        envelopes: Vec::new(),
    });
    project.tracks.push(track);
    let mut history = ProjectHistory::new(&project);
    let none = EditorSelection::default();

    // Three notes move: the label names the edit, not a generic change.
    if let ClipKind::Midi(midi) = &mut project.tracks[0].clips[0].kind {
        for note in &mut midi.notes[..3] {
            note.start = MusicalTime::from_ticks(PPQ / 2);
        }
    }
    history.observe(&mut project, none.clone(), false);
    // A fader move.
    project.tracks[0].volume = 0.4;
    history.observe(&mut project, none.clone(), false);
    // Rename the track.
    project.tracks[0].name = "New name".into();
    history.observe(&mut project, none.clone(), false);
    // Add an effect.
    project.tracks[0]
        .effects
        .push(BuiltinEffect::new(BuiltinEffectKind::Delay));
    history.observe(&mut project, none.clone(), false);

    let rows = history.rows();
    assert_eq!(rows.len(), 5, "{rows:?}");
    assert_eq!(rows[0], "Start");
    assert_eq!(rows[1], "Move 3 notes");
    assert_eq!(rows[2], "Move fader");
    assert_eq!(rows[3], "Rename track");
    assert!(rows[4].starts_with("Add "), "effect label: {}", rows[4]);
    assert!(rows[4].contains("DELAY"), "effect label: {}", rows[4]);
}

#[test]
fn jumping_to_a_step_matches_that_many_undo_and_redo_commands() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Jump", Tempo::from_bpm(120.0).unwrap());
    studio
        .project
        .tracks
        .push(Track::new(1, "A", TrackKind::Midi));
    studio.history = ProjectHistory::new(&studio.project);
    let none = EditorSelection::default();
    let mut states = vec![studio.project.clone()];
    for step in 0..5 {
        studio.project.tracks[0].volume = (step + 1) as f32 / 10.0;
        studio
            .history
            .observe(&mut studio.project, none.clone(), false);
        states.push(studio.project.clone());
    }
    assert_eq!(studio.history.rows().len(), 6);

    // Back to step 2 exactly as five keyboard undos would, then forward.
    studio.history_jump_to(2);
    assert_eq!(studio.project, states[2]);
    assert_eq!(studio.history.position(), 2);
    studio.history_jump_to(4);
    assert_eq!(studio.project, states[4]);
    assert_eq!(studio.history.position(), 4);
    studio.history_jump_to(0);
    assert_eq!(studio.project, states[0]);
    assert_eq!(studio.history.position(), 0);
    assert!(studio.history.can_redo());
    // Row 5 restores the full edited state.
    studio.history_jump_to(5);
    assert_eq!(studio.project, states[5]);
    assert!(!studio.history.can_redo());
}
