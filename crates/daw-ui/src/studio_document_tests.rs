// SPDX-License-Identifier: GPL-3.0-or-later
// Which project changes leave the song unsaved.

use super::super::*;

/// One audio track and one return, saved, with no undo steps yet.
fn studio() -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks = vec![
        Track::new(1, "Vocals", TrackKind::Audio),
        Track::new(2, "Reverb", TrackKind::Return),
    ];
    studio.history = ProjectHistory::new(&studio.project);
    studio.dirty = false;
    studio
}

fn observe(studio: &mut Studio) {
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
}

#[test]
fn an_edit_marks_the_song_unsaved_and_makes_one_undo_step() {
    let mut studio = studio();
    let length = studio.edit_project(|project| {
        project.tracks[0].name = "Lead".into();
        project.tracks[0].volume = 0.5;
        project.tracks.len()
    });
    assert_eq!(length, 2);
    assert!(studio.dirty);
    observe(&mut studio);
    assert_eq!(studio.history.undo_len(), 1);
}

#[test]
fn maintenance_changes_the_project_without_marking_it_unsaved() {
    let mut studio = studio();
    studio.project.tracks.swap(0, 1);
    let moved = studio.maintain_project(Project::keep_returns_last);
    assert!(moved);
    assert_eq!(studio.project.tracks[1].id, 2);
    assert!(!studio.dirty);
}

#[test]
fn undo_and_redo_mark_the_song_unsaved() {
    let mut studio = studio();
    studio.edit_project(|project| project.tracks[0].name = "Lead".into());
    observe(&mut studio);
    for (redo, name) in [(false, "Vocals"), (true, "Lead")] {
        studio.dirty = false;
        studio.history_step(redo);
        assert_eq!(studio.project.tracks[0].name, name);
        assert!(studio.dirty);
    }
}

#[test]
fn a_request_that_changes_nothing_does_not_mark_the_song_unsaved() {
    let mut studio = studio();
    let before = studio.project.clone();
    studio.history_step(false);
    // No such track, no send to turn down, and a return cannot send.
    studio.set_send_level(9, 2, 0.5);
    studio.set_send_level(1, 2, 0.0);
    studio.set_send_level(2, 2, 0.5);
    studio.toggle_send_pre_fader(9, 2);
    studio.toggle_send_pre_fader(2, 2);
    assert!(!studio.move_channel_effect(9, TrackEffectRef::Builtin(0), None));
    assert!(!studio.move_channel_effect(1, TrackEffectRef::Builtin(0), None));
    assert_eq!(studio.project, before);
    assert!(!studio.dirty);
}
