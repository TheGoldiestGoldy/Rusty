// SPDX-License-Identifier: GPL-3.0-or-later

//! Released and waiting piano previews: what releasing, retrying and
//! canceling them does.

use super::*;

#[test]
fn releasing_a_drag_on_a_second_open_clip_applies_it() {
    for resize in [false, true] {
        let (mut studio, clip, ctx) = phrase_studio();
        studio.piano_snap = false;
        studio.piano_zoom = 480.0;
        let mut other = studio.project.tracks[0].clone();
        other.id = 90;
        other.clips[0].id = 91;
        other.clips[0].kind = ClipKind::Midi(MidiClip::new(vec![test_note(62, 1440, 480)]));
        studio.project.tracks.push(other);
        // Both clips open only when the active clip is the last one selected.
        studio.arrangement_selection = vec![91, clip];
        studio.history = ProjectHistory::new(&studio.project);
        prime_editor(&mut studio, &ctx);
        let id = PianoNoteId { clip: 91, index: 0 };
        let before = studio.piano_note(id).unwrap();

        // Left to right: the first clip's 240 and 960, then this note.
        let mut rects = note_rects(&editor_frame(&mut studio, &ctx, vec![]));
        rects.sort_by(|a, b| a.left().total_cmp(&b.left()));
        assert!(rects.len() >= 3, "both clips are painted: {rects:?}");
        let rect = rects[2];
        let start = if resize {
            rect.right_center() - Vec2::new(1.0, 0.0)
        } else {
            rect.center()
        };
        drag_band(&mut studio, &ctx, start, start + Vec2::new(40.0, 0.0));
        let after = studio.piano_note(id).unwrap();
        if resize {
            assert_ne!(after.duration, before.duration);
        } else {
            assert_ne!(after.start, before.start);
        }
    }
}

#[test]
fn a_drop_the_editor_rejects_is_not_kept_waiting() {
    let (mut studio, clip, ctx) = phrase_studio();
    studio.piano_snap = false;
    studio.piano_zoom = 480.0;
    prime_editor(&mut studio, &ctx);
    let before = studio.project.clone();
    let rects = note_rects(&editor_frame(&mut studio, &ctx, vec![]));
    // Drop the second note exactly onto the first.
    drag_band(&mut studio, &ctx, rects[1].center(), rects[0].center());
    assert_eq!(studio.project, before, "clip {clip}");
    assert!(!studio.piano_lanes.preview_refused);
    assert!(studio.piano_note_drag.is_none());
}

#[test]
fn a_waiting_preview_is_discarded_when_its_notes_change() {
    let (mut studio, clip, _ctx) = phrase_studio();
    studio.history.set_memory_limit(1);
    let id = PianoNoteId { clip, index: 0 };
    let roll = studio.piano_roll(studio.piano_clip(clip).unwrap());
    assert!(studio.apply_piano_edit(&roll, PianoEdit::Velocities(vec![(id, 70)])));
    studio.piano_lanes.set_gesture(
        clip,
        LaneGesture::Paint {
            last: Pos2::ZERO,
            preview: BTreeMap::from([(id, 96)]),
        },
    );
    assert!(studio.finish_piano_gestures(clip).is_err());

    let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[0].kind else {
        unreachable!()
    };
    midi.notes.remove(0);
    let changed = studio.project.clone();
    studio.history.set_memory_limit(usize::MAX);
    assert_eq!(studio.finish_piano_gestures(clip), Ok(BTreeMap::new()));
    assert_eq!(studio.project, changed);
    assert!(!studio.piano_lanes.preview_refused);
    assert!(studio.piano_lanes.gesture().is_none());
}

#[test]
fn releasing_a_drag_over_a_trimmed_note_says_why_nothing_moved() {
    for resize in [false, true] {
        let (mut studio, _, ctx) = phrase_studio();
        studio.piano_snap = false;
        studio.piano_zoom = 480.0;
        let clip = &mut studio.project.tracks[0].clips[0];
        clip.duration = MusicalTime::from_ticks(1500);
        clip.kind = ClipKind::Midi(MidiClip::new(vec![
            test_note(64, 960, 480),
            test_note(60, 1600, 240),
        ]));
        studio.history = ProjectHistory::new(&studio.project);
        prime_editor(&mut studio, &ctx);
        let before = studio.project.clone();
        let rect = note_rects(&editor_frame(&mut studio, &ctx, vec![]))[0];
        let start = if resize {
            rect.right_center() - Vec2::new(1.0, 0.0)
        } else {
            rect.center()
        };
        drag_band(&mut studio, &ctx, start, start + Vec2::new(240.0, 0.0));
        assert_eq!(studio.project, before, "resize={resize}");
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("trimmed note")),
            "resize={resize}: {:?}",
            studio.error
        );
    }
}

/// A velocity preview across both open clips, refused by the history budget.
fn refused_velocity_across_clips() -> Studio {
    let mut studio = studio_with_open_clips();
    studio.history.set_memory_limit(1);
    let roll = open_roll(&studio);
    assert!(studio.apply_piano_edit(&roll, PianoEdit::Velocities(vec![(FIRST, 70)])));
    studio.piano_lanes.set_gesture(
        4,
        LaneGesture::Paint {
            last: Pos2::ZERO,
            preview: BTreeMap::from([(FIRST, 33), (SECOND, 77)]),
        },
    );
    assert!(studio.finish_piano_gestures(4).is_err());
    studio.history.set_memory_limit(usize::MAX);
    studio
}

#[test]
fn retry_waits_until_every_clip_in_the_preview_is_open_again() {
    let mut studio = refused_velocity_across_clips();
    let waiting = studio.project.clone();
    studio.arrangement_selection = vec![4];
    assert!(studio.finish_piano_gestures(4).is_err());
    assert_eq!(studio.project, waiting);
    assert!(studio.piano_lanes.preview_refused);

    studio.arrangement_selection = vec![2, 4];
    assert!(studio.finish_piano_gestures(4).is_ok());
    assert_eq!(studio.piano_note(FIRST).unwrap().velocity, 33);
    assert_eq!(studio.piano_note(SECOND).unwrap().velocity, 77);
}

#[test]
fn retry_applies_a_waiting_velocity_edit_while_another_clip_is_open() {
    let (mut studio, clip, ctx) = phrase_studio();
    let mut other = studio.project.tracks[0].clone();
    other.id = 90;
    other.clips[0].id = 91;
    studio.project.tracks.push(other);
    studio.history = ProjectHistory::new(&studio.project);
    studio.history.set_memory_limit(1);
    let id = PianoNoteId { clip, index: 0 };
    let roll = studio.piano_roll(studio.piano_clip(clip).unwrap());
    assert!(studio.apply_piano_edit(&roll, PianoEdit::Velocities(vec![(id, 70)])));
    studio.piano_lanes.set_gesture(
        clip,
        LaneGesture::Paint {
            last: Pos2::ZERO,
            preview: BTreeMap::from([(id, 96)]),
        },
    );
    assert!(studio.finish_piano_gestures(clip).is_err());
    studio.history.set_memory_limit(usize::MAX);
    studio.selected_clip = Some(91);
    studio.arrangement_selection = vec![91];

    prime_editor(&mut studio, &ctx);
    let output = editor_frame(&mut studio, &ctx, vec![]);
    click_at(
        &mut studio,
        &ctx,
        text_shape_center(&output, "retry").unwrap(),
    );
    assert_eq!(studio.piano_note(id).unwrap().velocity, 96);
    assert!(!studio.piano_lanes.preview_refused);
}

/// A velocity-lane preview on `id` that the history budget has refused.
fn refuse_velocity(studio: &mut Studio, id: PianoNoteId, velocity: u8) {
    studio.history.set_memory_limit(1);
    let roll = studio.piano_roll(studio.piano_clip(id.clip).unwrap());
    assert!(studio.apply_piano_edit(&roll, PianoEdit::Velocities(vec![(id, 70)])));
    studio.piano_lanes.set_gesture(
        id.clip,
        LaneGesture::Paint {
            last: Pos2::ZERO,
            preview: BTreeMap::from([(id, velocity)]),
        },
    );
    assert!(studio.finish_piano_gestures(id.clip).is_err());
    studio.history.set_memory_limit(usize::MAX);
}

#[test]
fn retry_ignores_clips_the_waiting_edit_does_not_change() {
    let mut studio = studio_with_open_clips();
    refuse_velocity(&mut studio, FIRST, 33);
    studio.selected_clip = Some(2);
    studio.arrangement_selection = vec![2];
    assert!(studio.finish_piano_gestures(2).is_ok());
    assert_eq!(studio.piano_note(FIRST).unwrap().velocity, 33);
}

#[test]
fn retry_keeps_waiting_while_a_note_it_changes_is_trimmed_away() {
    let (mut studio, clip, _ctx) = phrase_studio();
    let id = PianoNoteId { clip, index: 3 };
    refuse_velocity(&mut studio, id, 33);
    let full = studio.project.tracks[0].clips[0].duration;
    studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(4000);
    assert!(studio.finish_piano_gestures(clip).is_err());
    assert!(studio.piano_lanes.preview_refused);

    studio.project.tracks[0].clips[0].duration = full;
    assert!(studio.finish_piano_gestures(clip).is_ok());
    assert_eq!(studio.piano_note(id).unwrap().velocity, 33);
}

#[test]
fn a_waiting_edit_can_be_retried_from_another_editor_tab() {
    let (mut studio, clip, ctx) = phrase_studio();
    let id = PianoNoteId { clip, index: 0 };
    refuse_velocity(&mut studio, id, 33);
    studio.detail = Detail::Channel;
    let _ = detail_frame(&mut studio, &ctx, vec![]);
    let output = detail_frame(&mut studio, &ctx, vec![]);
    let retry = text_shape_center(&output, "retry").expect("retry is shown on every tab");
    for pressed in [true, false] {
        let _ = detail_frame(
            &mut studio,
            &ctx,
            vec![
                egui::Event::PointerMoved(retry),
                egui::Event::PointerButton {
                    pos: retry,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    assert_eq!(studio.piano_note(id).unwrap().velocity, 33);
    assert!(studio.error.is_none(), "{:?}", studio.error);
}

#[test]
fn shortcuts_keep_working_while_a_note_drag_waits() {
    let (mut studio, _, ctx) = phrase_studio();
    studio.piano_snap = false;
    studio.piano_zoom = 480.0;
    prime_editor(&mut studio, &ctx);
    let id = PianoNoteId {
        clip: studio.selected_clip.unwrap(),
        index: 0,
    };
    studio.history.set_memory_limit(1);
    let roll = studio.piano_roll(studio.piano_clip(id.clip).unwrap());
    assert!(studio.apply_piano_edit(&roll, PianoEdit::Velocities(vec![(id, 70)])));
    let start = note_rects(&editor_frame(&mut studio, &ctx, vec![]))[0].center();
    drag_band(&mut studio, &ctx, start, start + Vec2::new(10.0, 0.0));
    assert!(studio.piano_lanes.preview_refused);

    let view = studio.view;
    let _ = editor_frame(
        &mut studio,
        &ctx,
        vec![note_key(egui::Key::Tab, egui::Modifiers::NONE)],
    );
    assert!(studio.view != view, "tab still switches views");
}

#[test]
fn retry_is_not_blocked_by_a_frozen_clip_it_does_not_change() {
    let mut studio = studio_with_open_clips();
    refuse_velocity(&mut studio, FIRST, 33);
    // SECOND's track stays open beside the edit but is not part of it.
    let other = studio
        .project
        .tracks
        .iter_mut()
        .find(|track| track.clips.iter().any(|clip| clip.id == SECOND.clip))
        .unwrap();
    other.frozen = Some(daw_core::FrozenRender {
        path: PathBuf::from("freeze.wav"),
        frames: 0,
    });
    assert!(studio.finish_piano_gestures(FIRST.clip).is_ok());
    assert_eq!(studio.piano_note(FIRST).unwrap().velocity, 33);
}

#[test]
fn retry_is_not_blocked_by_a_selected_note_in_an_unrelated_recording() {
    let mut studio = studio_with_open_clips();
    refuse_velocity(&mut studio, FIRST, 33);
    make_session_capture(&mut studio, SECOND.clip);
    studio.piano_selection = BTreeSet::from([SECOND]);
    let result = studio.finish_piano_gestures(FIRST.clip);
    assert!(result.is_ok(), "{:?}", studio.error);
    assert_eq!(studio.piano_note(FIRST).unwrap().velocity, 33);
    assert_eq!(studio.piano_selection, BTreeSet::from([SECOND]));
}

#[test]
fn retry_keeps_waiting_while_the_edited_track_is_frozen() {
    let (mut studio, clip, _ctx) = phrase_studio();
    let id = PianoNoteId { clip, index: 0 };
    refuse_velocity(&mut studio, id, 33);
    studio.project.tracks[0].frozen = Some(daw_core::FrozenRender {
        path: PathBuf::from("freeze.wav"),
        frames: 0,
    });
    assert!(studio.finish_piano_gestures(clip).is_err());
    assert!(studio.piano_lanes.preview_refused);

    studio.project.tracks[0].frozen = None;
    assert!(studio.finish_piano_gestures(clip).is_ok());
    assert_eq!(studio.piano_note(id).unwrap().velocity, 33);
}
