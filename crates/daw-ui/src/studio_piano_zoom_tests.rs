// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

const PIANO_ZOOMED_ROW_H: f32 = PIANO_ROW_H + 4.0;

/// Selected note bodies carry the existing ember fill at the given row height.
fn zoomed_selected_note_rects(output: &egui::FullOutput, row_height: f32) -> Vec<Rect> {
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect)
                if rect.fill == EG_EMBER
                    && (rect.rect.height() - (row_height - 3.0)).abs() < 0.1 =>
            {
                Some(rect.rect)
            }
            _ => None,
        })
        .collect()
}

/// Screen heights of the C key labels currently inside the editor.
fn visible_c_labels(output: &egui::FullOutput) -> Vec<(String, f32)> {
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => {
                let label = text.galley.text();
                let center = text.visual_bounding_rect().center();
                (label.starts_with('C')
                    && label.len() <= 3
                    && label[1..].parse::<i8>().is_ok()
                    && center.x < 80.0
                    && shape.clip_rect.contains(center))
                .then(|| (label.to_owned(), center.y))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn pitch_zoom_keeps_the_viewed_pitches_after_scrolling_away() {
    let (mut studio, _, ctx) = phrase_studio();
    studio.fold = false;
    prime_editor(&mut studio, &ctx);
    let first = editor_frame(&mut studio, &ctx, vec![]);
    let zoom_in = text_shape_center(&first, "PITCH +").expect("pitch zoom-in control");
    // Scroll up, far from the clip's notes.
    let grid = Pos2::new(600.0, visible_c_labels(&first)[0].1);
    let _ = editor_frame(
        &mut studio,
        &ctx,
        vec![
            egui::Event::PointerMoved(grid),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, 700.0),
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    for _ in 0..30 {
        prime_editor(&mut studio, &ctx);
    }
    let before = visible_c_labels(&editor_frame(&mut studio, &ctx, vec![]));
    assert!(
        before.iter().all(|(label, _)| label != "C4"),
        "scrolled away from the notes: {before:?}"
    );
    let low = before.iter().map(|(_, y)| *y).fold(f32::MAX, f32::min);
    let high = before.iter().map(|(_, y)| *y).fold(f32::MIN, f32::max);
    let middle = before
        .iter()
        .min_by(|a, b| {
            let mid = (low + high) * 0.5;
            (a.1 - mid).abs().total_cmp(&(b.1 - mid).abs())
        })
        .expect("a C key is visible")
        .clone();
    click_at(&mut studio, &ctx, zoom_in);
    prime_editor(&mut studio, &ctx);
    let after = visible_c_labels(&editor_frame(&mut studio, &ctx, vec![]));
    let moved = after
        .iter()
        .find(|(label, _)| *label == middle.0)
        .unwrap_or_else(|| panic!("{} left the view: {after:?}", middle.0));
    assert!(
        (moved.1 - middle.1).abs() < 40.0,
        "{middle:?} moved to {moved:?}"
    );
}

#[test]
fn pitch_zoom_out_at_the_bottom_keeps_the_lowest_notes_in_view() {
    let (mut studio, clip_id, ctx) = phrase_studio();
    let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[0].kind else {
        unreachable!()
    };
    for (note, pitch) in midi.notes.iter_mut().zip([0, 2, 4, 5]) {
        note.pitch = pitch;
    }
    studio.history = ProjectHistory::new(&studio.project);
    select_phrase_notes(&mut studio, clip_id);
    studio.fold = false;
    prime_editor(&mut studio, &ctx);
    let zoom_in = {
        let first = editor_frame(&mut studio, &ctx, vec![]);
        text_shape_center(&first, "PITCH +").expect("pitch zoom-in control")
    };
    click_at(&mut studio, &ctx, zoom_in);
    prime_editor(&mut studio, &ctx);
    let zoomed = editor_frame(&mut studio, &ctx, vec![]);
    let zoom_out = text_shape_center(&zoomed, "PITCH -").expect("pitch zoom-out control");
    click_at(&mut studio, &ctx, zoom_out);
    prime_editor(&mut studio, &ctx);
    let output = editor_frame(&mut studio, &ctx, vec![]);
    let visible = output
        .shapes
        .iter()
        .filter(|shape| match &shape.shape {
            egui::Shape::Rect(rect) => {
                rect.fill == EG_EMBER
                    && (rect.rect.height() - (PIANO_ROW_H - 3.0)).abs() < 0.1
                    && shape.clip_rect.contains(rect.rect.center())
            }
            _ => false,
        })
        .count();
    assert_eq!(visible, 3, "the low notes stay in view");
}

#[test]
fn pitch_row_zoom_is_view_only_and_selected_notes_drag_one_zoomed_row() {
    let (mut studio, clip_id, ctx) = phrase_studio();
    select_phrase_notes(&mut studio, clip_id);
    studio.fold = false;
    prime_editor(&mut studio, &ctx);
    let before = studio.project.clone();
    let before_notes = clip_notes(&studio, clip_id);
    let selection = studio.piano_selection.clone();
    let initial = editor_frame(&mut studio, &ctx, vec![]);
    let rects = zoomed_selected_note_rects(&initial, PIANO_ROW_H);
    assert_eq!(rects.len(), 3);
    let before_center = rects[1].center();
    let zoom_in = text_shape_center(&initial, "PITCH +").expect("pitch zoom-in control");
    click_at(&mut studio, &ctx, zoom_in);
    prime_editor(&mut studio, &ctx);
    let zoomed = editor_frame(&mut studio, &ctx, vec![]);
    let height = PIANO_ZOOMED_ROW_H;
    let rects = zoomed_selected_note_rects(&zoomed, height);
    assert_eq!(rects.len(), 3, "all selected notes still visible");
    assert_eq!(studio.project, before, "zoom must not edit the project");
    assert_eq!(studio.piano_selection, selection);
    assert_eq!(studio.history.undo_len(), 0, "zoom is not an edit");
    // The middle of the view stays put, so a note moves in proportion to its distance from it.
    assert!(
        (rects[1].center().y - before_center.y).abs() < height * 3.0,
        "zoom must keep the viewed pitches in view"
    );

    let note = rects[0].center();
    drag_band(&mut studio, &ctx, note, note - Vec2::new(0.0, height));
    let after = clip_notes(&studio, clip_id);
    assert_eq!(after.len(), before_notes.len());
    for (index, note) in after.iter().enumerate() {
        let baseline = &before_notes[index];
        assert_eq!(note.start, baseline.start);
        assert_eq!(note.duration, baseline.duration);
        assert_eq!(note.pitch, baseline.pitch + u8::from(index < 3));
    }
    // One selected-note drag, one undo step that restores the notes.
    verify_one_undo(&mut studio, &before);
}

#[test]
fn pitch_row_zoom_out_restores_the_default_without_moving_time_or_notes() {
    let (mut studio, clip_id, ctx) = phrase_studio();
    studio.fold = true;
    select_phrase_notes(&mut studio, clip_id);
    prime_editor(&mut studio, &ctx);
    let before = studio.project.clone();
    let selection = studio.piano_selection.clone();
    let time_zoom = studio.piano_zoom;
    let initial = editor_frame(&mut studio, &ctx, vec![]);
    let original = zoomed_selected_note_rects(&initial, PIANO_ROW_H);
    assert_eq!(original.len(), 3, "all selected notes in folded rows");
    let zoom_in = text_shape_center(&initial, "PITCH +").expect("pitch zoom-in control");
    click_at(&mut studio, &ctx, zoom_in);
    prime_editor(&mut studio, &ctx);
    let enlarged = editor_frame(&mut studio, &ctx, vec![]);
    assert_eq!(
        zoomed_selected_note_rects(&enlarged, PIANO_ZOOMED_ROW_H).len(),
        original.len()
    );
    let zoom_out = text_shape_center(&enlarged, "PITCH -").expect("pitch zoom-out control");
    click_at(&mut studio, &ctx, zoom_out);
    prime_editor(&mut studio, &ctx);
    let restored = editor_frame(&mut studio, &ctx, vec![]);
    assert_eq!(
        zoomed_selected_note_rects(&restored, PIANO_ROW_H).len(),
        original.len(),
    );
    assert_eq!(studio.project, before);
    assert_eq!(studio.piano_selection, selection);
    assert_eq!(studio.piano_zoom, time_zoom);
}
