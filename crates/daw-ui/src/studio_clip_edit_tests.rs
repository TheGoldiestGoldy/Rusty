// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn note(start: i64, duration: i64) -> MidiNote {
    MidiNote {
        expression: None,
        step: Default::default(),
        pitch: 60,
        velocity: 100,
        muted: false,
        start: MusicalTime::from_ticks(start),
        duration: MusicalTime::from_ticks(duration),
    }
}

#[test]
fn new_arrangement_clip_keeps_pending_text_separate() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    let track = studio.project.tracks[0].id;
    studio.project.track_mut(track).unwrap().clips.clear();
    studio.selected_clip = None;
    studio.arrangement_selection.clear();
    studio.history = ProjectHistory::new(&studio.project);
    let original_name = studio.project.track_mut(track).unwrap().name.clone();
    studio
        .project
        .track_mut(track)
        .unwrap()
        .name
        .push_str(" editing");
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection.clone(), true);

    studio.create_empty_midi_clip_at(track, 0.0);
    let clip_id = studio.selected_clip.unwrap();
    let created_selection = studio.editor_selection();
    assert!(studio.history.pending.is_some());
    assert_eq!(studio.history.undo_len(), 1);
    studio.create_empty_midi_clip_at(track, 0.0);
    assert_eq!(studio.history.undo_len(), 1, "conflict creates no entry");

    studio
        .history
        .observe(&mut studio.project, created_selection.clone(), false);
    assert_eq!(studio.history.undo_len(), 2);
    studio.history_step(false);
    assert_eq!(studio.project.track_mut(track).unwrap().name, original_name);
    assert_eq!(
        studio.project.track_mut(track).unwrap().clips[0].id,
        clip_id
    );
    studio.history_step(false);
    assert!(studio.project.track_mut(track).unwrap().clips.is_empty());
    assert_eq!(studio.editor_selection(), selection);
    studio.history_step(true);
    assert_eq!(
        studio.project.track_mut(track).unwrap().clips[0].id,
        clip_id
    );
    assert_eq!(studio.editor_selection(), created_selection);
    studio.history_step(true);
    assert_eq!(
        studio.project.track_mut(track).unwrap().name,
        format!("{original_name} editing")
    );
}

#[test]
fn multi_clip_duplicate_is_one_edit_while_text_is_pending() {
    let mut studio = midi_trim_studio(0);
    studio.project.tracks.truncate(1);
    let mut other = studio.project.tracks[0].clone();
    other.id = 3;
    other.clips[0].id = 4;
    other.session_slots.clear();
    studio.project.tracks.push(other);
    studio.next_id = 5;
    studio.select_arrangement_clip(1, 2, false, false);
    studio.select_arrangement_clip(3, 4, true, false);
    let initial_selection = studio.editor_selection();
    studio.history = ProjectHistory::new(&studio.project);
    let original_name = studio.project.tracks[0].name.clone();
    studio.project.tracks[0].name.push_str(" editing");
    studio
        .history
        .observe(&mut studio.project, initial_selection.clone(), true);

    studio.duplicate_selected_clip();
    let duplicated_selection = studio.editor_selection();
    assert_eq!(duplicated_selection.clips, vec![5, 6]);
    assert_eq!(studio.history.undo_len(), 1);
    assert!(studio.history.pending.is_some());
    studio
        .history
        .observe(&mut studio.project, duplicated_selection.clone(), false);
    studio.history_step(false);
    assert_eq!(studio.project.tracks[0].name, original_name);
    assert_eq!(studio.project.tracks[0].clips.len(), 2);
    assert_eq!(studio.project.tracks[1].clips.len(), 2);
    studio.history_step(false);
    assert_eq!(studio.project.tracks[0].clips.len(), 1);
    assert_eq!(studio.project.tracks[1].clips.len(), 1);
    assert_eq!(studio.editor_selection(), initial_selection);
    studio.history_step(true);
    assert_eq!(studio.project.tracks[0].clips.len(), 2);
    assert_eq!(studio.project.tracks[1].clips.len(), 2);
    assert_eq!(studio.editor_selection(), duplicated_selection);
    studio.history_step(true);
    assert_eq!(
        studio.project.tracks[0].name,
        format!("{original_name} editing")
    );
}

#[test]
fn frozen_arrangement_selection_rejects_delete_cut_and_paste_atomically() {
    let mut studio = midi_trim_studio(0);
    studio.project.tracks.truncate(1);
    let mut other = studio.project.tracks[0].clone();
    other.id = 3;
    other.clips[0].id = 4;
    studio.project.tracks.push(other);
    studio.project.tracks[0].frozen = Some(daw_core::FrozenRender {
        path: "unused.wav".into(),
        frames: 1,
    });
    studio.selected_track = Some(3);
    studio.selected_clip = Some(4);
    studio.arrangement_selection = vec![2, 4];
    studio.clip_clipboard = vec![(3, studio.project.tracks[1].clips[0].clone())];
    let before = studio.project.clone();
    let clipboard = studio.clip_clipboard.clone();
    let undo = studio.history.undo_len();

    studio.delete_selected_clip();
    studio.edit_shortcut(false, false, true, false);
    studio.move_arrangement_selection(PPQ);
    studio.selected_track = Some(1);
    studio.selected_clip = Some(2);
    studio.paste_clip();
    assert_eq!(studio.project, before);
    assert_eq!(studio.clip_clipboard, clipboard);
    assert_eq!(studio.history.undo_len(), undo);
    assert!(studio.error.as_deref().unwrap().starts_with("unfreeze"));

    studio.change_frozen_track(1, false).unwrap();
    studio.arrangement_selection = vec![4, 2];
    studio.delete_selected_clip();
    assert!(
        studio
            .project
            .tracks
            .iter()
            .all(|track| track.clips.is_empty())
    );
}

#[test]
fn batch_edits_preserve_mixed_tracks_offsets_and_survive_save_reopen() {
    let temp = std::env::temp_dir().join(format!(
        "rustie-batch-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    fs::create_dir(&temp).unwrap();
    let wav = temp.join("source.wav");
    let mut writer = hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for sample in (0..48_000 * 6).map(|i| (i % 4096) as i16) {
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
    let source_bytes = fs::read(&wav).unwrap();
    let path = temp.join("editing.rusty");
    let mut studio = Studio::with_sample_rate(48_000);
    assert_eq!(studio.bar_ticks(), 4 * PPQ);
    studio.project.time_signature = TimeSignature::new(6, 8).unwrap();
    assert_eq!(studio.bar_ticks(), 3 * PPQ);
    let group_id = studio.next_id;
    let audio_id = group_id + 1;
    let audio_clip_id = audio_id + 1;
    studio.project.tracks[0].group_id = Some(group_id);
    studio
        .project
        .tracks
        .push(Track::new(group_id, "Group", TrackKind::Group));
    let mut audio = Track::new(audio_id, "Audio", TrackKind::Audio);
    audio.group_id = Some(group_id);
    audio.clips.push(Clip {
        id: audio_clip_id,
        start: MusicalTime::from_ticks(PPQ),
        duration: MusicalTime::from_ticks(8 * PPQ),
        kind: ClipKind::Audio(AudioClip {
            source: wav.clone(),
            source_offset_frames: 32,
            placement_offset_ns: 0,
            gain: 1.0,
            fade_in_ms: 0,
            fade_out_ms: 0,
            reversed: false,
            pitch_semitones: 0.0,
            fine_cents: 0.0,
            warped: false,
            warp: None,
            crossfade_in_ms: None,
            crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
        }),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    studio.project.tracks.push(audio);
    studio.next_id = studio.project.next_object_id().unwrap();
    studio.history = ProjectHistory::new(&studio.project);

    studio.select_arrangement_clip(1, 2, false, false);
    studio.select_arrangement_clip(audio_id, audio_clip_id, true, false);
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection.clone(), false);
    assert_eq!(studio.arrangement_move_delta(-studio.zoom), 0);
    studio.duplicate_selected_clip();
    let duplicated = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, duplicated, false);
    let duplicate_starts = studio
        .selected_arrangement_clips()
        .map(|(_, clip)| clip.start.ticks())
        .collect::<Vec<_>>();
    assert_eq!(duplicate_starts, vec![9 * PPQ, 10 * PPQ]);
    studio.history_step(false);
    assert_eq!(studio.editor_selection(), selection);
    assert!(studio.copy_selected_clip());
    studio.playhead_frame = studio.tick_to_frame(12 * PPQ + 7);
    let pasted_id = studio.next_id;
    studio.paste_clip();
    let pasted = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, pasted.clone(), false);
    assert_eq!(pasted.clips, vec![pasted_id, pasted_id + 1]);
    let starts = studio
        .selected_arrangement_clips()
        .map(|(track, clip)| (track.id, clip.start.ticks()))
        .collect::<Vec<_>>();
    assert_eq!(starts, vec![(1, 12 * PPQ), (audio_id, 13 * PPQ)]);
    studio.history_step(false);
    assert_eq!(studio.editor_selection(), selection);
    studio.history_step(true);
    assert_eq!(studio.editor_selection(), pasted);

    studio
        .project
        .tempo_map
        .insert(
            MusicalTime::from_ticks(13 * PPQ),
            Tempo::from_bpm(96.0).unwrap(),
        )
        .unwrap();
    let after_tempo = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, after_tempo, false);
    studio.playhead_frame = studio.tick_to_frame(14 * PPQ);
    studio.split_selected_clip();
    let right = studio
        .selected_arrangement_clips()
        .map(|(_, clip)| clip)
        .collect::<Vec<_>>();
    assert_eq!(right.len(), 2);
    assert!(right.iter().all(|clip| clip.start.ticks() == 14 * PPQ));
    let ClipKind::Audio(region) = &right[1].kind else {
        panic!("audio region")
    };
    assert_eq!(region.source_offset_frames, 30_032);
    let after_split = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, after_split.clone(), false);
    studio.delete_selected_clip();
    let after_delete = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, after_delete, false);
    studio.history_step(false);
    assert_eq!(studio.editor_selection(), after_split);

    studio.project_path = Some(path.clone());
    studio.save_project(false);
    studio.wait_for_save();
    assert!(studio.error.is_none(), "{:?}", studio.error);
    let saved = studio.project.clone();
    let mut reopened = Studio::with_sample_rate(48_000);
    reopened.load_project_path(path);
    assert!(reopened.error.is_none(), "{:?}", reopened.error);
    assert_eq!(reopened.project, saved);
    assert_eq!(reopened.media.len(), 1);
    assert_eq!(fs::read(wav).unwrap(), source_bytes);
    fs::remove_dir_all(temp).unwrap();
}

#[test]
fn session_copy_duplicate_and_delete_leave_arrangement_untouched() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.change_view(View::Session);
    let arrangement = studio.project.tracks[0].clips.clone();
    let original = studio.selected_clip.unwrap();
    let scene = studio.first_empty_scene(1).unwrap();
    assert!(studio.copy_selected_clip());
    assert_eq!(studio.clip_clipboard[0].1.id, original);
    studio.duplicate_selected_clip();
    let duplicated = studio.project.tracks[0].session_slots[&scene].id;
    assert_ne!(duplicated, original);
    studio.delete_selected_clip();
    assert!(!studio.project.tracks[0].session_slots.contains_key(&scene));
    studio.paste_clip();
    assert!(studio.project.tracks[0].session_slots.contains_key(&scene));
    assert_eq!(studio.project.tracks[0].clips, arrangement);
    assert_eq!(studio.project.next_object_id(), Some(studio.next_id));
    assert!(studio.project.prepare_session().is_ok());
}

#[test]
fn batch_capacity_failure_preserves_project_selection_and_next_id() {
    let mut studio = Studio::with_sample_rate(44_100);
    studio.select_arrangement_clip(1, 2, false, false);
    studio.select_arrangement_clip(3, 4, true, false);
    let template = studio.project.tracks[0].clips[0].clone();
    while studio.clip_count() < MAX_CLIPS - 1 {
        let mut clip = template.clone();
        clip.id = studio.next_id;
        studio.next_id += 1;
        studio.project.tracks[0].clips.push(clip);
    }
    let project = studio.project.clone();
    let selection = studio.editor_selection();
    let next_id = studio.next_id;
    studio.duplicate_selected_clip();
    assert!(studio.error.is_some());
    assert_eq!(studio.project, project);
    assert_eq!(studio.editor_selection(), selection);
    assert_eq!(studio.next_id, next_id);
}

#[test]
fn split_midi_preserves_notes_across_split_and_rebases_right() {
    let (left, right) = split_midi_notes(&[note(0, 480), note(720, 240), note(1200, 480)], 960);
    assert_eq!(left.len(), 2);
    assert_eq!(right.len(), 1);
    assert_eq!(right[0].start.ticks(), 240);
    let (left, right) = split_midi_notes(&[note(800, 500)], 960);
    assert_eq!(left[0].start.ticks(), 800);
    assert_eq!(left[0].duration.ticks(), 160);
    assert_eq!(right[0].start.ticks(), 0);
    assert_eq!(right[0].duration.ticks(), 340);
}

#[test]
fn splitting_a_note_rebases_expression_and_preserves_a_ramp() {
    use daw_core::model::{NoteExpression, NoteExpressionPoint};
    let mut original = note(800, 500);
    original.expression = Some(NoteExpression {
        channel: Some(3),
        pitch: vec![
            NoteExpressionPoint {
                tick: 0,
                value: 8000,
            },
            NoteExpressionPoint {
                tick: 320,
                value: 12000,
            },
        ],
        ..Default::default()
    });
    let (left, right) = split_midi_notes(&[original], 960);
    let left_expression = left[0].expression.as_ref().unwrap();
    let right_expression = right[0].expression.as_ref().unwrap();
    assert_eq!(left_expression.channel, Some(3));
    assert_eq!(left_expression.pitch.last().unwrap().value, 10000);
    assert_eq!(left_expression.pitch.last().unwrap().tick, 160);
    assert_eq!(
        right_expression.pitch[0],
        NoteExpressionPoint {
            tick: 0,
            value: 10000
        }
    );
    assert_eq!(
        right_expression.pitch[1],
        NoteExpressionPoint {
            tick: 160,
            value: 12000
        }
    );
}

#[test]
fn stretching_a_clip_scales_note_expression_ticks() {
    use daw_core::model::{NoteExpression, NoteExpressionPoint};
    let mut duration = MusicalTime::from_ticks(4 * PPQ);
    let mut midi = MidiClip::new(vec![{
        let mut note = note(0, 960);
        note.expression = Some(NoteExpression {
            channel: Some(2),
            pitch: vec![
                NoteExpressionPoint {
                    tick: 0,
                    value: 8192,
                },
                NoteExpressionPoint {
                    tick: 480,
                    value: 9000,
                },
                NoteExpressionPoint {
                    tick: 960,
                    value: 16_383,
                },
            ],
            ..Default::default()
        });
        note
    }]);
    stretch_midi_clip(&mut duration, &mut midi, 2, 1);
    assert_eq!(duration.ticks(), 8 * PPQ);
    assert_eq!(midi.notes[0].duration.ticks(), 1920);
    assert_eq!(
        midi.notes[0].expression.as_ref().unwrap().pitch,
        vec![
            NoteExpressionPoint {
                tick: 0,
                value: 8192
            },
            NoteExpressionPoint {
                tick: 960,
                value: 9000,
            },
            NoteExpressionPoint {
                tick: 1920,
                value: 16_383,
            },
        ]
    );
}

#[test]
fn split_plan_uses_exact_source_frames_at_44k_and_48k() {
    // A 4-second clip starting at bar 2 (8 s). Split at 9.5 s.
    for rate in [44_100_u32, 48_000] {
        let begin = 16 * PPQ;
        let end = begin + 8 * PPQ;
        let tick = begin + 3 * PPQ;
        let frame_at = |tick| frames_for_ticks(tick, 120.0, rate);
        let plan = plan_split(frame_at(tick), tick, begin, end, frame_at).unwrap();
        assert_eq!(plan.source_advance_frames, rate as u64 * 3 / 2);
        assert_eq!(plan.left_ticks, 3 * PPQ);
    }
}

#[test]
fn audio_split_preserves_sample_continuity_and_survives_project_roundtrip() {
    let bpm = 120.0;
    for rate in [44_100_u32, 48_000] {
        let mut project = Project::new("Audio seam", Tempo::from_bpm(bpm).unwrap());
        let mut track = Track::new(1, "Voice", TrackKind::Audio);
        let clip_start = 7 * PPQ + 13; // intentionally not at a bar boundary
        let duration = 8 * PPQ;
        let original_offset = 17_u64;
        track.clips.push(Clip {
            id: 2,
            start: MusicalTime::from_ticks(clip_start),
            duration: MusicalTime::from_ticks(duration),
            kind: ClipKind::Audio(AudioClip {
                source: "untouched.wav".into(),
                warped: false,
                warp: None,
                source_offset_frames: original_offset,
                placement_offset_ns: 0,
                gain: 1.0,
                fade_in_ms: 0,
                fade_out_ms: 0,
                reversed: false,
                pitch_semitones: 0.0,
                fine_cents: 0.0,
                crossfade_in_ms: None,
                crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
            }),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        project.tracks.push(track);
        let before = project.clone();
        let tick = clip_start + 3 * PPQ + 17;
        let frame_at = |tick| frames_for_ticks(tick, bpm, rate);
        let start_frame = frame_at(clip_start);
        let split_frame = frame_at(tick);
        let plan = plan_split(
            split_frame + 3,
            tick,
            clip_start,
            clip_start + duration,
            frame_at,
        )
        .unwrap();
        assert!(split_clip_in_project(
            &mut project,
            1,
            2,
            3,
            clip_start,
            clip_start + duration,
            plan,
        ));
        let clips = &project.tracks[0].clips;
        assert_eq!(clips.len(), 2);
        assert_eq!(
            clips[0].start.ticks() + clips[0].duration.ticks(),
            clips[1].start.ticks()
        );
        let ClipKind::Audio(left_audio) = &clips[0].kind else {
            panic!("audio left")
        };
        let ClipKind::Audio(right_audio) = &clips[1].kind else {
            panic!("audio right")
        };
        assert_eq!(left_audio.source_offset_frames, original_offset);
        assert_eq!(
            right_audio.source_offset_frames,
            original_offset + split_frame - start_frame
        );
        // Adjacent clips address adjacent source frames, not the cursor's
        // off-grid frame. This also detects one-frame rounding errors.
        let first_right_source_frame = right_audio.source_offset_frames;
        let last_left_source_frame = left_audio.source_offset_frames
            + frames_for_ticks(
                clips[0].start.ticks() + clips[0].duration.ticks(),
                bpm,
                rate,
            )
            - frames_for_ticks(clips[0].start.ticks(), bpm, rate)
            - 1;
        assert_eq!(first_right_source_frame, last_left_source_frame + 1);
        assert_eq!(left_audio.source, right_audio.source);
        let encoded = serde_json::to_vec(&project).unwrap();
        let reopened: Project = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(reopened, project);
        let mut history = ProjectHistory::new(&before);
        let selection = EditorSelection {
            track: Some(1),
            clip: Some(2),
            piano_note: None,
            clips: vec![2],
            piano_notes: BTreeSet::new(),
            piano_span: None,
            piano_note_owned: false,
        };
        history.observe(&mut before.clone(), selection.clone(), false);
        history.observe(&mut project, selection.clone(), false);
        assert!(history.undo(&mut project, selection.clone()).is_some());
        assert_eq!(project, before);
        assert!(history.redo(&mut project, selection).is_some());
        assert_eq!(project, reopened);
    }
}

#[test]
fn split_plan_rejects_boundaries_and_zero_length_clips() {
    let frame_at = |tick| frames_for_ticks(tick, 120.0, 44_100);
    assert!(plan_split(0, 0, 0, PPQ, frame_at).is_none());
    assert!(plan_split(frame_at(PPQ), PPQ, 0, PPQ, frame_at).is_none());
    assert!(plan_split(frame_at(PPQ) / 2, PPQ / 2, 0, 0, frame_at).is_none());
}

#[test]
fn left_trim_moves_start_and_clamps_to_available_room() {
    assert_eq!(clamped_left_trim(480, 0, 1920), 480);
    assert_eq!(
        clamped_left_trim(-480, 0, 1920),
        0,
        "cannot start before zero"
    );
    assert_eq!(
        clamped_left_trim(9999, 960, 1920),
        1919,
        "one tick must remain"
    );
    assert_eq!(clamped_left_trim(-9999, 960, 1920), -960);
}

#[test]
fn right_trim_never_crosses_source_end() {
    assert_eq!(clamped_right_duration(480, 1920, 5000), 2400);
    assert_eq!(clamped_right_duration(9999, 1920, 2000), 2000);
    assert_eq!(clamped_right_duration(-9999, 1920, 2000), 1);
}

#[test]
fn snapping_rounds_to_sixteenth_grid_and_handles_negative_drag() {
    assert_eq!(snapped_tick_delta(0, true, PPQ / 4), 0);
    assert_eq!(snapped_tick_delta(100, true, PPQ / 4), 0);
    assert_eq!(snapped_tick_delta(130, true, PPQ / 4), PPQ / 4);
    assert_eq!(snapped_tick_delta(-130, true, PPQ / 4), -(PPQ / 4));
    assert_eq!(snapped_tick_delta(137, false, PPQ / 4), 137);
    assert_eq!(
        snap_timeline_tick(
            TimeSignature::default(),
            &[],
            ArrangeGrid::Sixteenth,
            true,
            1800
        ),
        PPQ * 2
    );
}

/// The demo MIDI clip (track 1, clip 2) placed at `start` with eight
/// quarter notes and a mod-wheel lane, history reset to this state.
fn midi_trim_studio(start: i64) -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    let clip = studio.project.tracks[0]
        .clips
        .iter_mut()
        .find(|c| c.id == 2)
        .unwrap();
    clip.start = MusicalTime::from_ticks(start);
    clip.duration = MusicalTime::from_ticks(8 * PPQ);
    let ClipKind::Midi(midi) = &mut clip.kind else {
        panic!("demo clip is MIDI")
    };
    midi.notes = (0..8)
        .map(|i| MidiNote {
            pitch: 60 + i as u8,
            ..note(i * PPQ, PPQ * 3 / 4)
        })
        .collect();
    let lane = midi.controller_mut(ControllerTarget::Cc(1));
    lane.set_point(0, 0.1, false);
    lane.set_point(3 * PPQ, 0.9, false);
    lane.set_point(7 * PPQ + 10, 0.4, true);
    studio.history = ProjectHistory::new(&studio.project);
    studio
}

fn demo_clip(studio: &Studio) -> Clip {
    studio.project.tracks[0]
        .clips
        .iter()
        .find(|c| c.id == 2)
        .unwrap()
        .clone()
}

fn demo_midi(studio: &Studio) -> MidiClip {
    match demo_clip(studio).kind {
        ClipKind::Midi(midi) => midi,
        ClipKind::Audio(_) => panic!("demo clip is MIDI"),
    }
}

#[test]
fn midi_right_trim_then_extend_restores_every_note_and_controller() {
    let mut studio = midi_trim_studio(0);
    let before = demo_clip(&studio);
    studio.apply_clip_trim(2, ClipTrimEdge::Right, -4 * PPQ);
    let trimmed = demo_clip(&studio);
    assert_eq!(trimmed.duration.ticks(), 4 * PPQ);
    assert_eq!(
        trimmed.kind, before.kind,
        "notes and controllers are untouched"
    );
    studio.apply_clip_trim(2, ClipTrimEdge::Right, 4 * PPQ);
    assert_eq!(demo_clip(&studio), before);
    // Down to the one-tick minimum and back out: everything returns.
    studio.apply_clip_trim(2, ClipTrimEdge::Right, -100 * PPQ);
    assert_eq!(demo_clip(&studio).duration.ticks(), 1);
    studio.apply_clip_trim(2, ClipTrimEdge::Right, 8 * PPQ - 1);
    assert_eq!(demo_clip(&studio), before);
}

#[test]
fn midi_left_trim_then_extend_restores_every_note() {
    let mut studio = midi_trim_studio(4 * PPQ);
    let before = demo_clip(&studio);
    let durations: Vec<i64> = demo_midi(&studio)
        .notes
        .iter()
        .map(|n| n.duration.ticks())
        .collect();
    studio.apply_clip_trim(2, ClipTrimEdge::Left, 2 * PPQ);
    let trimmed = demo_clip(&studio);
    assert_eq!(
        (trimmed.start.ticks(), trimmed.duration.ticks()),
        (6 * PPQ, 6 * PPQ)
    );
    let midi = demo_midi(&studio);
    assert_eq!(midi.notes.len(), 8, "hidden notes are kept");
    assert_eq!(midi.notes[0].start.ticks(), -2 * PPQ);
    assert_eq!(
        midi.notes[2].start.ticks(),
        0,
        "a note at the cut stays visible at tick 0"
    );
    assert_eq!(
        midi.notes
            .iter()
            .map(|n| n.duration.ticks())
            .collect::<Vec<_>>(),
        durations,
        "edge drags never change note lengths"
    );
    assert_eq!(midi.controllers[0].points[0].time.ticks(), -2 * PPQ);
    studio.apply_clip_trim(2, ClipTrimEdge::Left, -2 * PPQ);
    assert_eq!(demo_clip(&studio), before);
    // To the one-tick minimum and back out again.
    studio.apply_clip_trim(2, ClipTrimEdge::Left, 100 * PPQ);
    let minimum = demo_clip(&studio);
    assert_eq!(minimum.duration.ticks(), 1);
    assert_eq!(minimum.start.ticks(), 12 * PPQ - 1);
    studio.apply_clip_trim(2, ClipTrimEdge::Left, -(8 * PPQ - 1));
    assert_eq!(demo_clip(&studio), before);
}

#[test]
fn midi_left_extend_past_earliest_note_reveals_empty_time() {
    let mut studio = midi_trim_studio(4 * PPQ);
    studio.apply_clip_trim(2, ClipTrimEdge::Left, -100 * PPQ);
    let clip = demo_clip(&studio);
    assert_eq!(
        clip.start.ticks(),
        0,
        "only the timeline start limits the edge"
    );
    assert_eq!(clip.duration.ticks(), 12 * PPQ);
    let midi = demo_midi(&studio);
    assert_eq!(
        midi.notes[0].start.ticks(),
        4 * PPQ,
        "notes stay where they were"
    );
    assert_eq!(midi.controllers[0].points[0].time.ticks(), 4 * PPQ);
}

#[test]
fn hidden_notes_are_silent_in_schedule_and_export() {
    let mut studio = midi_trim_studio(0);
    // Hide two notes on each side: the window keeps notes 2..=5.
    studio.apply_clip_trim(2, ClipTrimEdge::Left, 2 * PPQ);
    studio.apply_clip_trim(2, ClipTrimEdge::Right, -2 * PPQ);
    assert_eq!(demo_midi(&studio).notes.len(), 8);
    let node = Studio::track_midi_node(1).unwrap();
    let mut pitches: Vec<u8> = studio
        .compiled_midi_events()
        .iter()
        .filter_map(|(_, command)| match command {
            EngineCommand::NoteOn { node: n, note, .. } if *n == node => Some(*note),
            _ => None,
        })
        .collect();
    pitches.sort_unstable();
    assert_eq!(pitches, vec![62, 63, 64, 65]);
    studio.selected_track = Some(1);
    studio.selected_clip = Some(2);
    let (bytes, _) = studio.midi_export_bytes(false).unwrap();
    let imported = daw_core::import_midi(&bytes).unwrap();
    let mut exported: Vec<u8> = imported
        .tracks
        .iter()
        .flat_map(|t| t.clip.notes.iter().map(|n| n.pitch))
        .collect();
    exported.sort_unstable();
    assert_eq!(exported, vec![62, 63, 64, 65]);
}

#[test]
fn split_keeps_hidden_notes_on_the_right_side() {
    let mut project = Project::new("Split", Tempo::from_bpm(120.0).unwrap());
    let mut track = Track::new(1, "Keys", TrackKind::Midi);
    let mut midi = MidiClip::new(vec![
        note(-PPQ, PPQ / 2), // hidden by an earlier left trim
        note(0, PPQ),
        note(3 * PPQ, PPQ),
        note(5 * PPQ, PPQ), // hidden by an earlier right trim
    ]);
    let lane = midi.controller_mut(ControllerTarget::Cc(1));
    lane.points = vec![
        ControllerPoint {
            time: MusicalTime::from_ticks(-PPQ),
            value: 0.2,
            step: false,
            discontinuity: false,
        },
        ControllerPoint {
            time: MusicalTime::from_ticks(PPQ),
            value: 0.6,
            step: false,
            discontinuity: false,
        },
        ControllerPoint {
            time: MusicalTime::from_ticks(6 * PPQ),
            value: 1.0,
            step: false,
            discontinuity: false,
        },
    ];
    track.clips.push(Clip {
        id: 2,
        start: MusicalTime::from_ticks(8 * PPQ),
        duration: MusicalTime::from_ticks(4 * PPQ),
        kind: ClipKind::Midi(midi),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    project.tracks.push(track);
    let plan = SplitPlan {
        left_ticks: 2 * PPQ,
        source_advance_frames: 0,
        right_frames: 0,
    };
    assert!(split_clip_in_project(
        &mut project,
        1,
        2,
        3,
        8 * PPQ,
        12 * PPQ,
        plan
    ));
    let clips = &project.tracks[0].clips;
    let ClipKind::Midi(left) = &clips[0].kind else {
        panic!("left MIDI")
    };
    let ClipKind::Midi(right) = &clips[1].kind else {
        panic!("right MIDI")
    };
    let starts = |m: &MidiClip| m.notes.iter().map(|n| n.start.ticks()).collect::<Vec<_>>();
    assert_eq!(starts(left), vec![-PPQ, 0], "hidden-left notes stay left");
    assert_eq!(
        starts(right),
        vec![PPQ, 3 * PPQ],
        "hidden-right notes go right, rebased"
    );
    assert_eq!(clips[1].duration.ticks(), 2 * PPQ);
    assert_eq!(left.controllers[0].points[0].time.ticks(), -PPQ);
    assert_eq!(
        right.controllers[0].points.last().unwrap().time.ticks(),
        4 * PPQ
    );
}

#[test]
fn stretch_double_then_half_is_identity_for_even_ticks() {
    let mut studio = midi_trim_studio(PPQ);
    let before = demo_clip(&studio);
    let stretch = |num, den| ClipAction::Stretch {
        track: 1,
        clip: 2,
        factor_num: num,
        factor_den: den,
    };
    studio.apply_clip_action(stretch(2, 1));
    let doubled = demo_clip(&studio);
    assert_eq!(doubled.start, before.start, "clip start is kept");
    assert_eq!(doubled.duration.ticks(), 16 * PPQ);
    let midi = demo_midi(&studio);
    assert_eq!(midi.notes[1].start.ticks(), 2 * PPQ);
    assert_eq!(midi.notes[1].duration.ticks(), PPQ * 3 / 2);
    assert_eq!(midi.controllers[0].points[1].time.ticks(), 6 * PPQ);
    studio.apply_clip_action(stretch(1, 2));
    assert_eq!(demo_clip(&studio), before);
    // Halving first then doubling is exact for even tick positions.
    studio.apply_clip_action(stretch(1, 2));
    studio.apply_clip_action(stretch(2, 1));
    assert_eq!(demo_clip(&studio), before);
    // Notes never shrink below one tick.
    let mut tiny = MidiClip::new(vec![note(0, 1)]);
    let mut length = MusicalTime::from_ticks(1);
    stretch_midi_clip(&mut length, &mut tiny, 1, 2);
    assert_eq!((length.ticks(), tiny.notes[0].duration.ticks()), (1, 1));
}

#[test]
fn undo_after_midi_trim_restores_clip() {
    let mut studio = midi_trim_studio(2 * PPQ);
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    let before = studio.project.clone();
    studio.apply_clip_trim(2, ClipTrimEdge::Left, PPQ);
    let after_left = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, after_left, false);
    studio.apply_clip_trim(2, ClipTrimEdge::Right, -3 * PPQ);
    let after_right = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, after_right, false);
    let trimmed = studio.project.clone();
    studio.history_step(false);
    studio.history_step(false);
    assert_eq!(
        studio.project, before,
        "notes, controllers and edges restored exactly"
    );
    studio.history_step(true);
    studio.history_step(true);
    assert_eq!(studio.project, trimmed);
}

#[test]
fn audio_trim_preview_columns_map_to_fixed_source_frames() {
    // Committed clip starts on screen at x = 100 and plays from frame 1000.
    let frame = |x| audio_preview_source_frame(x, 100.0, 1_000, 50.0, 100_000);
    assert_eq!(frame(100.0), Some(1_000));
    assert_eq!(frame(140.0), Some(3_000));
    // A left-trim preview moves the rect's left edge to 140: the column
    // there still shows frame 3000, so the waveform does not slide.
    let (left, width) =
        clip_preview_bounds(100.0, 400.0, 0.0, Some((ClipTrimEdge::Left, 40.0)), 14.0);
    assert_eq!(frame(left), Some(3_000));
    // The right edge column is the same frame with or without the preview.
    assert_eq!(frame(left + width - 1.0), frame(499.0));
    // Extending left past the source start draws nothing there.
    assert_eq!(frame(80.0), Some(0));
    assert_eq!(frame(79.0), None);
    // Past the end of the file: nothing.
    assert_eq!(frame(100.0 + 99_000.0 / 50.0), None);
}

#[test]
fn midi_preview_window_follows_the_dragged_edge() {
    // 4 beats at 40 px per beat; content anchored at x = 100.
    let clip = 4 * PPQ;
    assert_eq!(
        clip_preview_tick_window(clip, false, 100.0, 100.0, 160.0, 40.0),
        (0, clip)
    );
    let (left, width) =
        clip_preview_bounds(100.0, 160.0, 0.0, Some((ClipTrimEdge::Left, 40.0)), 14.0);
    assert_eq!(
        clip_preview_tick_window(clip, true, 100.0, left, width, 40.0),
        (PPQ, clip)
    );
    let (left, width) =
        clip_preview_bounds(100.0, 160.0, 0.0, Some((ClipTrimEdge::Left, -40.0)), 14.0);
    assert_eq!(
        clip_preview_tick_window(clip, true, 100.0, left, width, 40.0),
        (-PPQ, clip)
    );
    let (left, width) =
        clip_preview_bounds(100.0, 160.0, 0.0, Some((ClipTrimEdge::Right, 80.0)), 14.0);
    assert_eq!(
        clip_preview_tick_window(clip, true, 100.0, left, width, 40.0),
        (0, 6 * PPQ)
    );
}

#[test]
fn clip_preview_bounds_keep_right_edge_fixed_for_left_trim() {
    let (x, w) = clip_preview_bounds(100.0, 200.0, 0.0, Some((ClipTrimEdge::Left, 40.0)), 14.0);
    assert_eq!((x, w), (140.0, 160.0));
    assert_eq!(x + w, 300.0);
    let (x, w) = clip_preview_bounds(100.0, 200.0, 0.0, Some((ClipTrimEdge::Right, 30.0)), 14.0);
    assert_eq!((x, w), (100.0, 230.0));
    let (x, w) = clip_preview_bounds(100.0, 200.0, -25.0, None, 14.0);
    assert_eq!((x, w), (75.0, 200.0));
}

#[test]
fn frame_tick_conversion_round_trips_within_one_tick() {
    for rate in [44_100_u32, 48_000, 96_000] {
        for bpm in [90.0_f64, 120.0, 137.5] {
            let ticks = 7 * PPQ + 123;
            let frames = frames_for_ticks(ticks, bpm, rate);
            let back = ticks_for_frames(frames, bpm, rate);
            assert!(
                (back - ticks).abs() <= 1,
                "rate {rate} bpm {bpm}: {ticks} -> {frames} -> {back}"
            );
        }
    }
}

/// The text a clip's menu paints, in order. A key cap follows its row.
fn clip_menu_texts(kind: TrackKind, audio_reversed: Option<bool>) -> Vec<String> {
    menu_texts(kind, audio_reversed, false)
}

fn menu_texts(kind: TrackKind, audio_reversed: Option<bool>, session: bool) -> Vec<String> {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut track_action = None;
    let mut clip_action = None;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 700.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clip_context_menu(
                    ui,
                    ClipMenuTarget {
                        track: 1,
                        clip: 2,
                        name: "Keys",
                        several: 1,
                        kind,
                        parent: None,
                        can_split: true,
                        can_paste_channel: false,
                        audio_reversed,
                        color: None,
                        crossfade_curve: session.then_some(daw_core::CrossfadeCurve::Linear),
                        session,
                    },
                    &[],
                    &mut track_action,
                    &mut clip_action,
                );
            });
        },
    );
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect()
}

#[test]
fn clip_context_menu_orders_its_rows_and_shows_the_key_of_every_row_that_has_one() {
    let labels = clip_menu_texts(TrackKind::Midi, None);
    let at = |label: &str| {
        labels
            .iter()
            .position(|text| text == label)
            .unwrap_or_else(|| panic!("{label} missing from {labels:?}"))
    };
    // The caps painted right after a row: one per key of its shortcut.
    let caps = |label: &str, keys: usize| labels[at(label) + 1..][..keys].to_vec();
    assert!(at("copy") < at("duplicate"));
    assert!(at("duplicate") < at("split at playhead"));
    assert!(at("split at playhead") < at("delete"));
    assert!(
        at("delete") < at("channel"),
        "track operations are a submenu after clip actions"
    );
    assert_eq!(caps("copy", 2), ["CTRL", "C"]);
    assert_eq!(caps("duplicate", 2), ["CTRL", "D"]);
    assert_eq!(caps("split at playhead", 1), ["S"]);
    assert_eq!(caps("delete", 1), ["DEL"]);
    for row in ["consolidate", "colour", "stretch", "channel"] {
        // A cap's legend is in capitals; the next row's name is not.
        let cap = labels
            .get(at(row) + 1)
            .filter(|next| !next.chars().any(char::is_lowercase));
        assert_eq!(cap, None, "{row} has no key, so no cap follows it");
    }
    assert!(
        !labels.iter().any(|text| text == "CLIP ACTIONS"),
        "copy is lowercase: {labels:?}"
    );

    let audio = clip_menu_texts(TrackKind::Audio, Some(false));
    let reverse = audio.iter().position(|text| text == "reverse").unwrap();
    assert_eq!(audio[reverse + 1], "R");
}

#[test]
fn track_compatibility_separates_audio_and_midi() {
    let audio = ClipKind::Audio(AudioClip {
        source: "a.wav".into(),
        warped: false,
        warp: None,
        source_offset_frames: 0,
        placement_offset_ns: 0,
        gain: 1.0,
        fade_in_ms: 0,
        fade_out_ms: 0,
        reversed: false,
        pitch_semitones: 0.0,
        fine_cents: 0.0,
        crossfade_in_ms: None,
        crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
    });
    let midi = ClipKind::Midi(MidiClip::default());
    assert!(track_kind_accepts_clip(TrackKind::Audio, &audio));
    assert!(!track_kind_accepts_clip(TrackKind::Midi, &audio));
    assert!(track_kind_accepts_clip(TrackKind::Midi, &midi));
    assert!(!track_kind_accepts_clip(TrackKind::Audio, &midi));
    assert!(!track_kind_accepts_clip(TrackKind::Group, &midi));
}

/// The menu of a Session clip offers neither: both would do nothing there.
#[test]
fn a_session_clip_menu_offers_no_colour_and_no_crossfade_curve() {
    let session = menu_texts(TrackKind::Audio, Some(false), true);
    for row in ["colour", "crossfade curve"] {
        assert!(!session.iter().any(|text| text == row), "{session:?}");
    }
    assert!(session.iter().any(|text| text == "duplicate"));
    let arrangement = clip_menu_texts(TrackKind::Audio, Some(false));
    assert!(arrangement.iter().any(|text| text == "colour"));
}

/// The Session grid shows no clip colour and has no crossfades. Rusty must
/// not say that it changed one, nor call the song changed.
#[test]
fn a_session_clip_takes_no_colour_or_curve_and_rusty_does_not_say_it_did() {
    let mut studio = Studio::with_sample_rate(48_000);
    let mut track = Track::new(1, "Keys", TrackKind::Midi);
    track.session_slots.insert(
        1,
        Clip {
            id: 50,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(MidiClip::default()),
            scale_override: None,
            groove: None,
            color: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
        },
    );
    studio.project.tracks = vec![track];
    studio.view = View::Session;
    studio.dirty = false;
    let before = studio.project.clone();
    let color = Some(daw_core::TimelineColor::Mint);
    for action in [
        ClipAction::SetColor {
            track: 1,
            clip: 50,
            color,
        },
        ClipAction::SetCrossfadeCurve {
            track: 1,
            clip: 50,
            curve: daw_core::CrossfadeCurve::Linear,
        },
    ] {
        studio.status.clear();
        studio.apply_clip_action(action);
        assert!(studio.project == before);
        assert!(!studio.dirty, "nothing changed");
        assert!(!studio.status.contains("updated"), "{}", studio.status);
    }
}
