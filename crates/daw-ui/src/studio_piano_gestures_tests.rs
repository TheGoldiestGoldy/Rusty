// SPDX-License-Identifier: GPL-3.0-or-later
// Queue 07: resizing a selection, creating notes and pitch row height, all
// driven through real pointer, wheel and key events.

use super::*;
use egui::{CursorIcon, Event, Key, Modifiers, MouseWheelUnit, PointerButton};

/// Three unequal notes and a fourth one that is never selected.
const PHRASE: [(u8, i64, i64); 4] = [
    (60, 480, 960),
    (62, 720, 720),
    (64, 960, 480),
    (65, 1200, 720),
];

/// A sixteenth grid at two ticks per pixel.
fn gesture_studio(notes: &[(u8, i64, i64)]) -> (Studio, u64, egui::Context) {
    let (mut studio, clip, ctx) = phrase_studio();
    studio.project.tracks[0].clips[0].kind = ClipKind::Midi(MidiClip::new(
        notes
            .iter()
            .map(|&(pitch, start, length)| test_note(pitch, start, length))
            .collect(),
    ));
    studio.history = ProjectHistory::new(&studio.project);
    studio.choose_piano_division(EditDivision::Sixteenth);
    studio.piano_snap = true;
    studio.piano_zoom = 480.0;
    prime_editor(&mut studio, &ctx);
    (studio, clip, ctx)
}

fn select(studio: &mut Studio, clip: u64, indices: &[usize]) {
    for (count, &index) in indices.iter().enumerate() {
        studio.select_note(PianoNoteId { clip, index }, count > 0);
    }
    studio.piano_keyboard_focus = true;
    observe_frame(studio);
}

fn timing(studio: &Studio, clip: u64) -> Vec<(i64, i64)> {
    let ClipKind::Midi(midi) = &studio.piano_clip(clip).unwrap().kind else {
        unreachable!()
    };
    midi.notes
        .iter()
        .map(|note| (note.start.ticks(), note.duration.ticks()))
        .collect()
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

/// Painted note bodies, lowest pitch first.
fn bodies(output: &egui::FullOutput, row: f32) -> Vec<Rect> {
    let mut rects: Vec<Rect> = Vec::new();
    for entry in &output.shapes {
        if let egui::Shape::Rect(shape) = &entry.shape
            && (shape.rect.height() - (row - 3.0)).abs() < 0.05
            && shape.rect.width() >= 5.9
            && entry.clip_rect.contains(shape.rect.center())
            && !rects.contains(&shape.rect)
        {
            rects.push(shape.rect);
        }
    }
    rects.sort_by(|a, b| b.top().total_cmp(&a.top()));
    rects
}

fn frame_bodies(studio: &mut Studio, ctx: &egui::Context) -> Vec<Rect> {
    bodies(&editor_frame(studio, ctx, vec![]), PIANO_ROW_H)
}

fn pause(studio: &mut Studio, ctx: &egui::Context) {
    for _ in 0..30 {
        let _ = editor_frame(studio, ctx, vec![]);
    }
}

fn wheel(studio: &mut Studio, ctx: &egui::Context, lines: f32, modifiers: Modifiers) {
    let _ = editor_frame(
        studio,
        ctx,
        vec![Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: Vec2::new(0.0, lines),
            modifiers,
        }],
    );
}

fn key_event(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    }
}

#[test]
fn right_edge_lengthens_the_whole_selection_by_one_delta() {
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    select(&mut studio, clip, &[0, 1, 2]);
    let selection = studio.piano_selection.clone();
    let before = studio.project.clone();
    let note = frame_bodies(&mut studio, &ctx)[1];
    let press = note.right_center() - Vec2::new(4.0, 0.0);
    drag_band(&mut studio, &ctx, press, press + Vec2::new(130.0, 0.0));
    assert_eq!(
        timing(&studio, clip),
        [(480, 1200), (720, 960), (960, 720), (1200, 720)]
    );
    assert_eq!(studio.piano_selection, selection);
    verify_one_undo(&mut studio, &before);
}

#[test]
fn left_edge_moves_every_start_and_keeps_every_end() {
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    select(&mut studio, clip, &[0, 1, 2]);
    let selection = studio.piano_selection.clone();
    let before = studio.project.clone();
    let note = frame_bodies(&mut studio, &ctx)[1];
    let press = note.left_center() + Vec2::new(4.0, 0.0);
    drag_band(&mut studio, &ctx, press, press + Vec2::new(110.0, 0.0));
    assert_eq!(
        timing(&studio, clip),
        [(720, 720), (960, 480), (1200, 240), (1200, 720)]
    );
    assert_eq!(studio.piano_selection, selection);
    verify_one_undo(&mut studio, &before);
}

#[test]
fn off_grid_notes_keep_their_offset_when_the_shared_delta_snaps() {
    for (edge, expected) in [
        (1.0, [(241, 481), (607, 723)]),
        (-1.0, [(481, 1), (847, 243)]),
    ] {
        let (mut studio, clip, ctx) = gesture_studio(&[(60, 241, 241), (64, 607, 483)]);
        select(&mut studio, clip, &[0, 1]);
        let note = frame_bodies(&mut studio, &ctx)[1];
        let press = Pos2::new(
            note.center().x + edge * (note.width() * 0.5 - 3.0),
            note.center().y,
        );
        drag_band(&mut studio, &ctx, press, press + Vec2::new(125.0, 0.0));
        assert_eq!(timing(&studio, clip), expected, "edge {edge}");
    }
}

#[test]
fn a_resize_reaches_every_open_clip_in_one_undo() {
    let mut studio = studio_with_open_clips();
    studio.piano_zoom = 480.0;
    studio.piano_snap = false;
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    prime_editor(&mut studio, &ctx);
    studio.select_note(FIRST, false);
    studio.select_note(SECOND, true);
    observe_frame(&mut studio);
    let before = studio.project.clone();
    let leftmost = frame_bodies(&mut studio, &ctx)
        .into_iter()
        .min_by(|a, b| {
            a.left()
                .total_cmp(&b.left())
                .then(b.top().total_cmp(&a.top()))
        })
        .unwrap();
    let press = leftmost.right_center() - Vec2::new(2.0, 0.0);
    drag_band(&mut studio, &ctx, press, press + Vec2::new(15.5, 0.0));
    for id in [FIRST, SECOND] {
        let note = studio.piano_note(id).unwrap();
        assert_eq!(
            (note.start.ticks(), note.duration.ticks()),
            (109, PPQ / 2 + 31)
        );
    }
    verify_one_undo(&mut studio, &before);
}

#[test]
fn a_resize_stops_for_the_whole_group_at_its_first_limit() {
    // Snap off: the shortest note keeps one tick.
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    studio.piano_snap = false;
    select(&mut studio, clip, &[0, 1, 2]);
    let press = frame_bodies(&mut studio, &ctx)[0].right_center() - Vec2::new(4.0, 0.0);
    drag_band(&mut studio, &ctx, press, press - Vec2::new(400.0, 0.0));
    assert_eq!(
        timing(&studio, clip),
        [(480, 481), (720, 241), (960, 1), (1200, 720)]
    );
    // Snap on: the last whole step the shortest note allows.
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    select(&mut studio, clip, &[0, 1, 2]);
    let press = frame_bodies(&mut studio, &ctx)[0].right_center() - Vec2::new(4.0, 0.0);
    drag_band(&mut studio, &ctx, press, press - Vec2::new(400.0, 0.0));
    assert_eq!(
        timing(&studio, clip),
        [(480, 720), (720, 480), (960, 240), (1200, 720)]
    );
    // The left end can't cross the start of the clip.
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    select(&mut studio, clip, &[0, 1, 2]);
    let press = frame_bodies(&mut studio, &ctx)[2].left_center() + Vec2::new(4.0, 0.0);
    drag_band(&mut studio, &ctx, press, press - Vec2::new(400.0, 0.0));
    assert_eq!(
        timing(&studio, clip),
        [(0, 1440), (240, 1200), (480, 960), (1200, 720)]
    );
}

#[test]
fn a_left_resize_onto_another_start_is_refused_whole() {
    let (mut studio, clip, ctx) = gesture_studio(&[(60, 480, 480), (64, 960, 480), (64, 720, 120)]);
    select(&mut studio, clip, &[0, 1]);
    let before = studio.project.clone();
    let press = frame_bodies(&mut studio, &ctx)[0].left_center() + Vec2::new(4.0, 0.0);
    drag_band(&mut studio, &ctx, press, press - Vec2::new(120.0, 0.0));
    assert_eq!(studio.project, before);
    assert!(studio.error.as_deref().unwrap().contains("already starts"));
    observe_frame(&mut studio);
    assert!(!studio.history.can_undo());
}

#[test]
fn every_selected_note_previews_the_resize_it_will_get() {
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    select(&mut studio, clip, &[0, 1, 2]);
    let before = studio.project.clone();
    let rest = frame_bodies(&mut studio, &ctx);
    let press = rest[0].left_center() + Vec2::new(4.0, 0.0);
    let end = press + Vec2::new(120.0, 0.0);
    let _ = editor_frame(&mut studio, &ctx, vec![Event::PointerMoved(press)]);
    let _ = editor_frame(&mut studio, &ctx, vec![button(press, true)]);
    let shown = bodies(
        &editor_frame(&mut studio, &ctx, vec![Event::PointerMoved(end)]),
        PIANO_ROW_H,
    );
    assert_eq!(studio.project, before, "a preview is not an edit");
    let _ = editor_frame(&mut studio, &ctx, vec![button(end, false)]);
    let saved = frame_bodies(&mut studio, &ctx);
    assert_eq!(shown.len(), 4);
    for index in 0..4 {
        assert!((shown[index].left() - saved[index].left()).abs() < 0.1);
        assert!((shown[index].right() - saved[index].right()).abs() < 0.1);
        let moved = if index < 3 { 120.0 } else { 0.0 };
        assert!((shown[index].left() - rest[index].left() - moved).abs() < 0.1);
    }
}

#[test]
fn escape_and_focus_loss_drop_a_left_resize() {
    for cancel in [
        key_event(Key::Escape, true, Modifiers::NONE),
        Event::WindowFocused(false),
    ] {
        let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
        select(&mut studio, clip, &[0, 1, 2]);
        let before = studio.project.clone();
        let press = frame_bodies(&mut studio, &ctx)[0].left_center() + Vec2::new(4.0, 0.0);
        let end = press + Vec2::new(120.0, 0.0);
        for event in [
            Event::PointerMoved(press),
            button(press, true),
            Event::PointerMoved(end),
        ] {
            let _ = editor_frame(&mut studio, &ctx, vec![event]);
        }
        assert!(studio.piano_note_drag.is_some());
        let _ = editor_frame(&mut studio, &ctx, vec![cancel]);
        assert!(studio.piano_note_drag.is_none());
        let _ = editor_frame(&mut studio, &ctx, vec![button(end, false)]);
        assert_eq!(studio.project, before);
        observe_frame(&mut studio);
        assert!(!studio.history.can_undo());
    }
}

#[test]
fn the_edge_of_an_unselected_note_resizes_only_that_note() {
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    select(&mut studio, clip, &[0, 1, 2]);
    let press = frame_bodies(&mut studio, &ctx)[3].left_center() + Vec2::new(4.0, 0.0);
    drag_band(&mut studio, &ctx, press, press + Vec2::new(120.0, 0.0));
    assert_eq!(
        timing(&studio, clip),
        [(480, 960), (720, 720), (960, 480), (1440, 480)]
    );
    assert_eq!(
        studio.piano_selection,
        BTreeSet::from([PianoNoteId { clip, index: 3 }])
    );
}

#[test]
fn edges_reach_just_outside_a_note_and_the_middle_still_moves_it() {
    // Two pixels outside the right end, over free grid.
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    select(&mut studio, clip, &[0]);
    let press = frame_bodies(&mut studio, &ctx)[0].right_center() + Vec2::new(1.0, 0.0);
    drag_band(&mut studio, &ctx, press, press + Vec2::new(120.0, 0.0));
    assert_eq!(timing(&studio, clip)[0], (480, 1200));
    // A nine pixel note is split into thirds.
    for (x, expected) in [(1.0, (497, 1)), (4.5, (560, 18)), (8.0, (480, 98))] {
        let (mut studio, clip, ctx) = gesture_studio(&[(60, 480, 18)]);
        studio.piano_snap = false;
        select(&mut studio, clip, &[0]);
        let note = frame_bodies(&mut studio, &ctx)[0];
        let press = note.left_center() + Vec2::new(x, 0.0);
        drag_band(&mut studio, &ctx, press, press + Vec2::new(40.0, 0.0));
        assert_eq!(timing(&studio, clip)[0], expected, "{x} px in");
    }
    // Where two notes touch, the body under the pointer wins.
    let (mut studio, clip, ctx) = gesture_studio(&[(60, 480, 480), (60, 960, 480)]);
    let left = frame_bodies(&mut studio, &ctx)
        .into_iter()
        .min_by(|a, b| a.left().total_cmp(&b.left()))
        .unwrap();
    let press = left.right_center() + Vec2::new(1.0, 0.0);
    drag_band(&mut studio, &ctx, press, press + Vec2::new(120.0, 0.0));
    assert_eq!(timing(&studio, clip), [(480, 480), (1200, 240)]);
}

#[test]
fn the_pointer_shows_an_edge_before_the_press() {
    let (mut studio, _, ctx) = gesture_studio(&PHRASE);
    let note = frame_bodies(&mut studio, &ctx)[0];
    for (pos, resize) in [
        (note.left_center() + Vec2::new(3.0, 0.0), true),
        (note.right_center() - Vec2::new(3.0, 0.0), true),
        (note.right_center() + Vec2::new(1.0, 0.0), true),
        (note.center(), false),
    ] {
        let _ = editor_frame(&mut studio, &ctx, vec![Event::PointerMoved(pos)]);
        let icon = editor_frame(&mut studio, &ctx, vec![])
            .platform_output
            .cursor_icon;
        assert_eq!(icon == CursorIcon::ResizeHorizontal, resize, "{pos:?}");
    }
}

#[test]
fn a_left_resize_keeps_expression_at_its_own_time() {
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    let points = |ticks: [i64; 2]| {
        ticks
            .map(|tick| daw_core::model::NoteExpressionPoint { tick, value: 9000 })
            .to_vec()
    };
    let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[0].kind else {
        unreachable!()
    };
    midi.notes[0].expression = Some(daw_core::model::NoteExpression {
        channel: Some(3),
        pitch: points([360, 600]),
        ..Default::default()
    });
    studio.history = ProjectHistory::new(&studio.project);
    for (drag, start, expected) in [(120.0, 720, [120, 360]), (-240.0, 240, [600, 840])] {
        select(&mut studio, clip, &[0]);
        let press = frame_bodies(&mut studio, &ctx)[0].left_center() + Vec2::new(4.0, 0.0);
        drag_band(&mut studio, &ctx, press, press + Vec2::new(drag, 0.0));
        let note = studio.piano_note(PianoNoteId { clip, index: 0 }).unwrap();
        assert_eq!((note.start.ticks(), note_end(&note)), (start, 1440));
        let expression = note.expression.unwrap();
        assert_eq!(expression.channel, Some(3));
        assert_eq!(expression.pitch, points(expected));
    }
}

#[test]
fn only_a_double_click_on_empty_grid_creates_a_note() {
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    select(&mut studio, clip, &[0, 1]);
    let note = frame_bodies(&mut studio, &ctx)[0];
    let before = studio.project.clone();
    // Two rows below the lowest note, at tick 1000.
    let empty = Pos2::new(note.left() + 260.0, note.center().y + 2.0 * PIANO_ROW_H);
    click_at(&mut studio, &ctx, empty);
    assert_eq!(studio.project, before, "one click creates nothing");
    let cleared = frame_bodies(&mut studio, &ctx)[0];
    assert!(
        (cleared.top() - note.top()).abs() < 0.1,
        "clearing the selection keeps the grid still: {cleared:?} {note:?}"
    );
    assert!(
        studio.piano_selection.is_empty(),
        "one click clears the selection"
    );
    pause(&mut studio, &ctx);
    drag_band(&mut studio, &ctx, empty, empty + Vec2::new(80.0, 20.0));
    pause(&mut studio, &ctx);
    click_at(&mut studio, &ctx, empty);
    pause(&mut studio, &ctx);
    assert_eq!(
        studio.project, before,
        "slow clicks and drags create nothing"
    );
    observe_frame(&mut studio);
    for _ in 0..5 {
        click_at(&mut studio, &ctx, empty);
    }
    let notes = clip_notes(&studio, clip);
    assert_eq!(notes.len(), 5, "rapid clicks still create one note");
    let added = notes.iter().find(|note| note.pitch == 58).unwrap();
    assert_eq!(added.start.ticks(), 960);
    assert_eq!(added.duration.ticks(), studio.piano_note_length.ticks());
    assert_eq!(studio.piano_selection.len(), 1);
    verify_one_undo(&mut studio, &before);
}

#[test]
fn double_clicks_on_the_ruler_the_keys_or_a_note_create_nothing() {
    let (mut studio, _, ctx) = gesture_studio(&PHRASE);
    let output = editor_frame(&mut studio, &ctx, vec![]);
    let ruler = ruler_rect(&output);
    let note = bodies(&output, PIANO_ROW_H)[0];
    let before = studio.project.clone();
    for pos in [
        Pos2::new(note.center().x, ruler.center().y),
        Pos2::new(ruler.left() + 20.0, note.center().y),
        note.center(),
    ] {
        click_at(&mut studio, &ctx, pos);
        click_at(&mut studio, &ctx, pos);
        assert_eq!(studio.project, before, "{pos:?}");
        pause(&mut studio, &ctx);
    }
}

#[test]
fn a_chord_stamp_needs_a_double_click_on_empty_grid() {
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    studio.piano_stamp = Some(PianoStamp {
        kind: ChordKind::Minor7,
        inversion: 0,
    });
    // The stamp button can wrap the toolbar, so look after it appears.
    let note = frame_bodies(&mut studio, &ctx)[0];
    let before = studio.project.clone();
    let empty = note.center() + Vec2::new(500.0, 0.0);
    click_at(&mut studio, &ctx, empty);
    assert_eq!(studio.project, before);
    pause(&mut studio, &ctx);
    click_at(&mut studio, &ctx, note.center());
    click_at(&mut studio, &ctx, note.center());
    assert_eq!(studio.project, before, "a note body is not empty grid");
    pause(&mut studio, &ctx);
    click_at(&mut studio, &ctx, empty);
    click_at(&mut studio, &ctx, empty);
    assert_eq!(clip_notes(&studio, clip).len(), 8);
    verify_one_undo(&mut studio, &before);
}

#[test]
fn alt_wheel_changes_row_height_around_the_pointer() {
    for fold in [false, true] {
        let (mut studio, _, ctx) = gesture_studio(&[(60, 480, 960), (64, 960, 480)]);
        studio.fold = fold;
        // Folding changes the rows, so center on the notes again.
        studio.piano_scroll_clip = None;
        prime_editor(&mut studio, &ctx);
        let before = studio.project.clone();
        let time_zoom = studio.piano_zoom;
        let note = frame_bodies(&mut studio, &ctx)[0];
        // A quarter of the way down the row.
        let row_top = note.top() - 1.0;
        let pointer = Pos2::new(note.center().x, row_top + PIANO_ROW_H * 0.25);
        let _ = editor_frame(&mut studio, &ctx, vec![Event::PointerMoved(pointer)]);
        wheel(&mut studio, &ctx, 3.0, Modifiers::ALT);
        pause(&mut studio, &ctx);
        let zoomed = bodies(&editor_frame(&mut studio, &ctx, vec![]), 24.0);
        assert_eq!(zoomed.len(), 2, "three notches make rows 24 px high");
        let anchor = (pointer.y - (zoomed[0].top() - 1.0)) / 24.0;
        // egui may round the scroll offset by up to half a pixel.
        assert!((anchor - 0.25).abs() * 24.0 < 1.0, "fold {fold}: {anchor}");
        assert!((zoomed[0].left() - note.left()).abs() < 0.1);
        // A drag of one tall row is one pitch row.
        let grab = zoomed[0].center();
        drag_band(&mut studio, &ctx, grab, grab - Vec2::new(0.0, 24.0));
        let step = if fold { 2 } else { 1 };
        assert_eq!(
            studio
                .piano_note(studio.piano_selected.unwrap())
                .unwrap()
                .pitch,
            60 + step
        );
        verify_one_undo(&mut studio, &before);
        assert_eq!(studio.piano_zoom, time_zoom);
    }
}

#[test]
fn row_height_is_view_state_with_limits_and_a_reset() {
    let (mut studio, _, ctx) = gesture_studio(&PHRASE);
    let before = studio.project.clone();
    studio.dirty = false;
    let pointer = frame_bodies(&mut studio, &ctx)[1].center();
    let _ = editor_frame(&mut studio, &ctx, vec![Event::PointerMoved(pointer)]);
    for (lines, height) in [
        (40.0, 48.0),
        (-1.0, 46.0),
        (-40.0, 12.0),
        (0.5, 12.0),
        (0.5, 14.0),
    ] {
        wheel(&mut studio, &ctx, lines, Modifiers::ALT);
        pause(&mut studio, &ctx);
        assert!(
            !bodies(&editor_frame(&mut studio, &ctx, vec![]), height).is_empty(),
            "{lines} notches should give {height} px"
        );
    }
    studio.reset_zoom(ZoomTarget::Detail);
    pause(&mut studio, &ctx);
    assert!(!frame_bodies(&mut studio, &ctx).is_empty());
    assert_eq!(studio.project, before);
    assert!(!studio.dirty);
    observe_frame(&mut studio);
    assert!(!studio.history.can_undo());
}

#[test]
fn a_plain_wheel_still_scrolls_and_row_zoom_waits_for_a_held_note() {
    let (mut studio, _, ctx) = gesture_studio(&PHRASE);
    let note = frame_bodies(&mut studio, &ctx)[1];
    let press = note.center();
    let _ = editor_frame(&mut studio, &ctx, vec![Event::PointerMoved(press)]);
    let _ = editor_frame(&mut studio, &ctx, vec![button(press, true)]);
    let held = press + Vec2::new(120.0, 0.0);
    let _ = editor_frame(&mut studio, &ctx, vec![Event::PointerMoved(held)]);
    let dragging = frame_bodies(&mut studio, &ctx);
    wheel(&mut studio, &ctx, 2.0, Modifiers::ALT);
    pause(&mut studio, &ctx);
    let during = frame_bodies(&mut studio, &ctx);
    assert_eq!(during.len(), 4, "rows keep their height during the drag");
    assert!(
        (during[1].top() - dragging[1].top()).abs() < 0.1,
        "and do not scroll"
    );
    let _ = editor_frame(&mut studio, &ctx, vec![button(held, false)]);
    prime_editor(&mut studio, &ctx);
    let after = bodies(&editor_frame(&mut studio, &ctx, vec![]), 22.0);
    assert_eq!(after.len(), 4, "the zoom applies after release");
    wheel(&mut studio, &ctx, 1.0, Modifiers::NONE);
    pause(&mut studio, &ctx);
    let scrolled = bodies(&editor_frame(&mut studio, &ctx, vec![]), 22.0);
    assert!(scrolled[1].top() > after[1].top() + 20.0);
}

#[test]
fn alt_space_arrows_step_the_selected_lengths_without_playing() {
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    select(&mut studio, clip, &[0, 1, 2]);
    // Steps are grid steps even while the mouse moves by ticks.
    studio.piano_snap = false;
    studio.playing = true;
    let before = studio.project.clone();
    let alt = Modifiers::ALT;
    let _ = editor_frame(&mut studio, &ctx, vec![key_event(Key::Space, true, alt)]);
    assert!(studio.playing, "alt+space is not the transport");
    let _ = editor_frame(
        &mut studio,
        &ctx,
        vec![key_event(Key::ArrowRight, true, alt)],
    );
    assert_eq!(
        timing(&studio, clip),
        [(480, 1200), (720, 960), (960, 720), (1200, 720)]
    );
    verify_one_undo(&mut studio, &before);
    // Two arrows in one frame are two steps. Space is let go in it too.
    let _ = editor_frame(
        &mut studio,
        &ctx,
        vec![
            key_event(Key::ArrowLeft, true, alt),
            key_event(Key::ArrowLeft, false, alt),
            key_event(Key::ArrowLeft, true, alt),
            key_event(Key::Space, false, alt),
        ],
    );
    assert_eq!(
        timing(&studio, clip),
        [(480, 720), (720, 480), (960, 240), (1200, 720)]
    );
    // The chord is over: Alt+arrow moves notes in time again.
    let _ = editor_frame(
        &mut studio,
        &ctx,
        vec![key_event(Key::ArrowRight, true, alt)],
    );
    assert_eq!(timing(&studio, clip)[0], (481, 720));
    // Losing the window while Space is down also ends the chord.
    let _ = editor_frame(&mut studio, &ctx, vec![key_event(Key::Space, true, alt)]);
    let _ = editor_frame(&mut studio, &ctx, vec![Event::WindowFocused(false)]);
    let _ = editor_frame(
        &mut studio,
        &ctx,
        vec![key_event(Key::ArrowRight, true, alt)],
    );
    assert_eq!(timing(&studio, clip)[0], (482, 720));
    let _ = editor_frame(
        &mut studio,
        &ctx,
        vec![key_event(Key::Space, true, Modifiers::NONE)],
    );
    assert!(!studio.playing, "space alone is the transport");
}

#[test]
fn one_click_on_empty_grid_moves_the_paste_line() {
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    select(&mut studio, clip, &[0, 1]);
    let note = frame_bodies(&mut studio, &ctx)[0];
    // Two rows below the lowest note, at tick 1000.
    let empty = Pos2::new(note.left() + 260.0, note.center().y + 2.0 * PIANO_ROW_H);
    click_at(&mut studio, &ctx, empty);
    assert_eq!(studio.piano_insertion, Some(960));
}

#[test]
fn shift_arrows_step_lengths_when_the_desktop_keeps_alt_space() {
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    select(&mut studio, clip, &[0, 1, 2]);
    let before = studio.project.clone();
    let start = timing(&studio, clip);
    let press = |studio: &mut Studio, key| {
        let _ = editor_frame(studio, &ctx, vec![key_event(key, true, Modifiers::SHIFT)]);
    };
    press(&mut studio, Key::ArrowRight);
    assert_eq!(
        timing(&studio, clip),
        [(480, 1200), (720, 960), (960, 720), (1200, 720)]
    );
    verify_one_undo(&mut studio, &before);
    press(&mut studio, Key::ArrowLeft);
    assert_eq!(timing(&studio, clip), start);
    press(&mut studio, Key::ArrowLeft);
    assert_eq!(
        timing(&studio, clip),
        [(480, 720), (720, 480), (960, 240), (1200, 720)]
    );
    // The shortest note is now one step long, so nothing moves.
    press(&mut studio, Key::ArrowLeft);
    assert_eq!(timing(&studio, clip)[2], (960, 240));
    assert!(studio.status.contains("limit"));
}

#[test]
fn the_tools_menu_steps_the_selected_lengths() {
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    for (title, expected) in [("lengthen one step", 1200), ("shorten one step", 960)] {
        select(&mut studio, clip, &[0, 1, 2]);
        let toolbar = editor_frame(&mut studio, &ctx, vec![]);
        let tools = text_shape_center(&toolbar, "TOOLS").expect("tools menu");
        click_at(&mut studio, &ctx, tools);
        let menu = editor_frame(&mut studio, &ctx, vec![]);
        let item = text_shape_center(&menu, title).expect("length step in tools");
        click_at(&mut studio, &ctx, item);
        assert_eq!(timing(&studio, clip)[0], (480, expected), "{title}");
    }
}

/// A five-note voicing, C3 E♭3 G3 B♭3 D4, on one start.
const FIVE_NOTE_CHORD: [(u8, i64, i64); 5] = [
    (48, 960, 960),
    (51, 960, 960),
    (55, 960, 960),
    (58, 960, 960),
    (62, 960, 960),
];

#[test]
fn five_selected_notes_resize_together_from_either_edge() {
    for (from_left, drag, expected) in [(false, 120.0, (960, 1200)), (true, 120.0, (1200, 720))] {
        let (mut studio, clip, ctx) = gesture_studio(&FIVE_NOTE_CHORD);
        select(&mut studio, clip, &[0, 1, 2, 3, 4]);
        let before = studio.project.clone();
        let notes = frame_bodies(&mut studio, &ctx);
        assert_eq!(notes.len(), 5, "every voice is in view");
        let press = if from_left {
            notes[2].left_center() + Vec2::new(4.0, 0.0)
        } else {
            notes[2].right_center() - Vec2::new(4.0, 0.0)
        };
        drag_band(&mut studio, &ctx, press, press + Vec2::new(drag, 0.0));
        assert_eq!(timing(&studio, clip), [expected; 5]);
        assert_eq!(studio.piano_selection.len(), 5);
        verify_one_undo(&mut studio, &before);
    }
}

#[test]
fn a_held_space_never_turns_into_the_transport_while_the_roll_has_keys() {
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    select(&mut studio, clip, &[0]);
    studio.playing = true;
    let space = |studio: &mut Studio, pressed, modifiers| {
        let event = key_event(Key::Space, pressed, modifiers);
        let _ = editor_frame(studio, &ctx, vec![event]);
    };
    space(&mut studio, true, Modifiers::ALT);
    // Alt is let go first, so key repeat goes on sending a bare Space.
    space(&mut studio, true, Modifiers::NONE);
    assert!(studio.playing, "a key repeat is not a new press");
    space(&mut studio, true, Modifiers::NONE);
    assert!(studio.playing, "nor is the next one");
    space(&mut studio, false, Modifiers::NONE);
    space(&mut studio, true, Modifiers::NONE);
    assert!(!studio.playing, "a new press of space is the transport");
}

#[test]
fn a_box_selection_grows_with_the_notes_it_holds() {
    let (mut studio, clip, ctx) = gesture_studio(&[(60, 960, 480), (64, 960, 480)]);
    select(&mut studio, clip, &[0, 1]);
    studio.piano_span = Some(PianoSpan {
        start: 960,
        end: 1440,
    });
    let note = frame_bodies(&mut studio, &ctx)[0];
    let press = note.left_center() + Vec2::new(4.0, 0.0);
    drag_band(&mut studio, &ctx, press, press - Vec2::new(120.0, 0.0));
    assert_eq!(timing(&studio, clip), [(720, 720), (720, 720)]);
    assert_eq!(
        studio.piano_span,
        Some(PianoSpan {
            start: 720,
            end: 1440
        })
    );
    let _ = editor_frame(
        &mut studio,
        &ctx,
        vec![key_event(Key::ArrowRight, true, Modifiers::SHIFT)],
    );
    assert_eq!(
        studio.piano_span,
        Some(PianoSpan {
            start: 720,
            end: 1680
        })
    );
    // The copied phrase starts where the paste line is.
    assert!(studio.piano_copy());
    studio.piano_insertion = Some(2880);
    assert!(studio.piano_paste(), "{:?}", studio.error);
    assert_eq!(timing(&studio, clip)[2..], [(2880, 960), (2880, 960)]);
}

#[test]
fn a_length_chord_stays_with_a_roll_that_cannot_edit() {
    let (mut studio, clip, ctx) = gesture_studio(&PHRASE);
    select(&mut studio, clip, &[0, 1]);
    studio.project.tracks[0].frozen = Some(daw_core::FrozenRender {
        path: "unused.wav".into(),
        frames: 1,
    });
    studio.playing = false;
    let before = studio.project.clone();
    for (key, modifiers) in [
        (Key::Space, Modifiers::ALT),
        (Key::ArrowRight, Modifiers::ALT),
        (Key::ArrowRight, Modifiers::SHIFT),
    ] {
        let _ = editor_frame(&mut studio, &ctx, vec![key_event(key, true, modifiers)]);
    }
    assert_eq!(studio.project, before);
    assert_eq!(studio.error, None);
    assert!(!studio.status.contains("moved clip"), "{}", studio.status);
}

#[test]
fn a_box_selection_follows_a_trimmed_note_that_grows() {
    let (mut studio, clip, ctx) = gesture_studio(&[(64, 480, 3840)]);
    studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(960);
    studio.history = ProjectHistory::new(&studio.project);
    prime_editor(&mut studio, &ctx);
    select(&mut studio, clip, &[0]);
    studio.piano_span = Some(PianoSpan {
        start: 480,
        end: 960,
    });
    let _ = editor_frame(
        &mut studio,
        &ctx,
        vec![key_event(Key::ArrowRight, true, Modifiers::SHIFT)],
    );
    assert_eq!(timing(&studio, clip), [(480, 720)]);
    assert_eq!(
        studio.piano_span,
        Some(PianoSpan {
            start: 480,
            end: 1200
        })
    );
}

// ------------------------------------------------- notes as fast as he clicks

/// Notes go here: ten beats and ten pitches, all in view. The one note of the
/// clip lies behind them and says where the rows are.
const TOP_PITCH: u8 = 64;
const GUIDE: (u8, i64, i64) = (60, 14 * PPQ, 240);

/// The piano roll with a clock that the test turns, closing the undo step at
/// the end of each frame as the app does.
struct FastRoll {
    studio: Studio,
    clip: u64,
    ctx: egui::Context,
    time: f64,
    width: f32,
    /// Something that lies above the grid, as a menu or a help bubble does.
    above: Option<(Rect, egui::Order)>,
}

impl FastRoll {
    fn new(width: f32, notes: &[(u8, i64, i64)]) -> Self {
        let (mut studio, clip, ctx) = gesture_studio(notes);
        studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(16 * PPQ);
        studio.history = ProjectHistory::new(&studio.project);
        studio.piano_zoom = 92.0;
        studio.playhead_frame = studio.tick_to_frame(20 * PPQ);
        let mut roll = Self {
            studio,
            clip,
            ctx,
            time: 10.0,
            width,
            above: None,
        };
        for _ in 0..3 {
            roll.frame(1.0, vec![]);
        }
        roll
    }

    fn frame(&mut self, seconds: f64, events: Vec<Event>) -> egui::FullOutput {
        self.time += seconds;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(self.width, 750.0),
            )),
            time: Some(self.time),
            focused: true,
            events,
            ..Default::default()
        };
        let studio = &mut self.studio;
        let above = self.above;
        self.ctx.run(input, |ctx| {
            studio.begin_paced_frame(ctx);
            studio.close_finished_undo_step(ctx);
            studio.editor_shortcuts(ctx);
            let clip = studio.piano_editable_clip().cloned().expect("an open clip");
            egui::CentralPanel::default().show(ctx, |ui| studio.piano_editor(ui, &clip));
            if let Some((rect, order)) = above {
                // A help bubble takes no click of its own.
                let sense = if order == egui::Order::Tooltip {
                    egui::Sense::hover()
                } else {
                    egui::Sense::click()
                };
                egui::Area::new(egui::Id::new("above the grid"))
                    .order(order)
                    .fixed_pos(rect.min)
                    .show(ctx, |ui| ui.allocate_exact_size(rect.size(), sense));
            }
            let held = studio.undo_step_stays_open(ctx, Instant::now());
            let selection = studio.editor_selection();
            studio
                .history
                .observe_frame(&mut studio.project, selection, held, true);
        })
    }

    /// Ten pixels into `beat`, in the middle of the row of `pitch`.
    fn cell(&mut self, pitch: u8, beat: i64) -> Pos2 {
        let output = self.frame(0.0, vec![]);
        let guide = bodies(&output, PIANO_ROW_H)
            .into_iter()
            .max_by(|a, b| a.left().total_cmp(&b.left()))
            .expect("the guide note is in view");
        let beats = beat - GUIDE.1 / PPQ;
        let rows = f32::from(GUIDE.0) - f32::from(pitch);
        Pos2::new(
            guide.left() + beats as f32 * 92.0 + 10.0,
            guide.center().y + rows * PIANO_ROW_H,
        )
    }

    /// Button down for 33 ms, and up. It takes 33 ms.
    fn click(&mut self, pos: Pos2) {
        self.frame(0.0, vec![Event::PointerMoved(pos), button(pos, true)]);
        self.frame(0.033, vec![button(pos, false)]);
    }

    /// A double-click with 100 ms between its two presses. It takes `period`.
    fn double_click(&mut self, pos: Pos2, period: f64) {
        self.click(pos);
        self.frame(0.04, vec![]);
        self.frame(0.027, vec![]);
        self.click(pos);
        let left = period - 0.133;
        self.frame(left / 2.0, vec![]);
        self.frame(left / 2.0, vec![]);
    }

    /// The pitch and start of every note except the guide.
    fn made(&self) -> Vec<(u8, i64)> {
        clip_notes(&self.studio, self.clip)
            .iter()
            .map(|note| (note.pitch, note.start.ticks()))
            .filter(|&note| note != (GUIDE.0, GUIDE.1))
            .collect()
    }
}

fn places(count: usize) -> Vec<(u8, i64)> {
    (0..count)
        .map(|index| (TOP_PITCH - (index / 10) as u8, (index % 10) as i64))
        .collect()
}

#[test]
fn every_fast_and_every_slow_double_click_makes_its_note() {
    for count in [8, 100] {
        for period in [0.2, 0.31, 0.45, 0.65] {
            let mut roll = FastRoll::new(1400.0, &[GUIDE]);
            let mut wanted = Vec::new();
            for (pitch, beat) in places(count) {
                let pos = roll.cell(pitch, beat);
                roll.double_click(pos, period);
                wanted.push((pitch, beat * PPQ));
            }
            wanted.sort_by_key(|&(pitch, start)| (start, pitch));
            let made = roll.made();
            assert_eq!(made.len(), count, "{count} pairs, {period} s apart");
            assert_eq!(made, wanted, "{count} pairs, {period} s apart");
        }
    }
}

#[test]
fn each_fast_double_click_is_one_undo_step() {
    let mut roll = FastRoll::new(1400.0, &[GUIDE]);
    for (pitch, beat) in places(8) {
        let pos = roll.cell(pitch, beat);
        roll.double_click(pos, 0.31);
    }
    assert_eq!(roll.studio.history.undo_len(), 8);
    for left in (0..8).rev() {
        roll.studio.history_step(false);
        assert_eq!(roll.made().len(), left);
    }
    assert!(!roll.studio.history.can_undo());
}

#[test]
fn a_click_at_another_place_just_before_does_not_cost_the_note() {
    let mut roll = FastRoll::new(1400.0, &[GUIDE]);
    let elsewhere = roll.cell(56, 9);
    let pos = roll.cell(62, 3);
    for (pitch, beat, seconds) in [(62, 3, 0.267), (61, 5, 0.05)] {
        roll.click(elsewhere);
        roll.frame(seconds, vec![]);
        let pos = Pos2::new(
            pos.x + (beat - 3) as f32 * 92.0,
            pos.y + f32::from(62 - pitch) * PIANO_ROW_H,
        );
        roll.double_click(pos, 1.0);
        assert!(roll.made().contains(&(pitch, beat * PPQ)), "{seconds}");
    }
    assert_eq!(roll.made().len(), 2);
}

/// A slow frame hands over several clicks together.
#[test]
fn clicks_that_arrive_in_one_frame_all_count() {
    let pair = |pos: Pos2| {
        [
            Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
            button(pos, true),
            button(pos, false),
        ]
    };
    let mut roll = FastRoll::new(1400.0, &[GUIDE]);
    let first = roll.cell(62, 3);
    let second = roll.cell(59, 6);
    roll.frame(1.0, pair(first).into());
    roll.frame(0.02, vec![]);
    assert_eq!(roll.made(), [(62, 3 * PPQ)]);

    // Two notes in one frame, and the button goes down again in it.
    let mut roll = FastRoll::new(1400.0, &[GUIDE]);
    let mut events: Vec<_> = pair(first).into();
    events.extend(pair(second));
    events.extend([Event::PointerMoved(first), button(first, true)]);
    roll.frame(1.0, events);
    roll.frame(0.02, vec![button(first, false)]);
    roll.frame(1.0, vec![]);
    assert_eq!(roll.made(), [(62, 3 * PPQ), (59, 6 * PPQ)]);
    assert_eq!(roll.studio.history.undo_len(), 2, "each is one step");
    roll.studio.history_step(false);
    assert_eq!(roll.made(), [(62, 3 * PPQ)], "the last one goes first");
}

#[test]
fn the_note_goes_where_the_button_came_up() {
    let mut roll = FastRoll::new(1400.0, &[GUIDE]);
    let pos = roll.cell(62, 3);
    roll.click(pos);
    roll.frame(0.067, vec![Event::PointerMoved(pos), button(pos, true)]);
    let away = pos + Vec2::new(184.0, 2.0 * PIANO_ROW_H);
    roll.frame(0.033, vec![button(pos, false), Event::PointerMoved(away)]);
    roll.frame(1.0, vec![]);
    assert_eq!(roll.made(), [(62, 3 * PPQ)]);
}

/// A short note leaves most of its cell empty, so the next quick click still
/// lands on empty grid.
#[test]
fn more_quick_clicks_on_one_place_still_make_one_note() {
    for clicks in 2..=7 {
        let mut roll = FastRoll::new(1400.0, &[GUIDE]);
        roll.studio.choose_piano_division(EditDivision::Quarter);
        roll.studio.piano_note_length = PianoGrid::ThirtySecond;
        let pos = roll.cell(62, 3) + Vec2::new(70.0, 0.0);
        for _ in 0..clicks {
            roll.click(pos);
            roll.frame(0.067, vec![]);
        }
        assert_eq!(roll.made(), [(62, 3 * PPQ)], "{clicks} clicks");
    }
}

// --------------------------------------------- the grid stays where it is

/// Text in the output: what it says, whether it is cut, and where it stands.
fn shown_texts(output: &egui::FullOutput) -> Vec<(String, bool, Rect)> {
    let texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
        egui::Shape::Text(text) => Some((
            text.galley.text().to_owned(),
            text.galley.elided,
            text.visual_bounding_rect(),
        )),
        _ => None,
    });
    texts.collect()
}

/// The chord name follows the selection and the notes under the playhead. It
/// stands at the right end of the note strip, in a window of 900 to 1700 px
/// with the library open (the smallest widths here) or closed.
#[test]
fn naming_a_chord_never_moves_the_grid_or_covers_the_note_strip() {
    for (pitches, name) in [
        ([60, 63, 66], "C diminished"),
        // B, D#, F# and A# over A#: the longest kind of name.
        ([58, 59, 63], "A# "),
    ] {
        for width in (630..=1700).step_by(10) {
            let chord = pitches.map(|pitch| (pitch, 0, PPQ));
            let mut roll = FastRoll::new(width as f32, &chord);
            let look = |roll: &mut FastRoll| {
                roll.frame(0.1, vec![]);
                let output = roll.frame(0.1, vec![]);
                (ruler_rect(&output).top(), shown_texts(&output))
            };
            let (rest, texts) = look(&mut roll);
            let (_, _, dash) = texts.iter().find(|text| text.0 == "—").expect("no chord");
            let end = dash.right();
            let clip = roll.clip;
            select(&mut roll.studio, clip, &[0, 1, 2]);
            let selected = look(&mut roll);
            roll.studio.piano_selection.clear();
            roll.studio.piano_selected = None;
            roll.studio.playhead_frame = 0;
            let sounding = look(&mut roll);
            for (how, (top, texts)) in [("selected", selected), ("sounding", sounding)] {
                assert_eq!(top, rest, "{width} px, {how}");
                let Some((_, cut, place)) = texts.iter().find(|text| text.0.starts_with(name))
                else {
                    assert_ne!(name, "C diminished", "{width} px, {how}");
                    continue;
                };
                assert!((place.right() - end).abs() < 3.0, "{width} px, {how}");
                assert!(place.right() <= width as f32);
                assert!(how == "selected" || !cut, "{width} px: there is room");
                assert!(width < 740 || !cut, "{width} px, {how}");
                for (text, _, other) in &texts {
                    let same_line = (other.center().y - place.center().y).abs() < 12.0;
                    if same_line && !text.starts_with(name) {
                        assert!(other.right() < place.left(), "{width} px: over {text:?}");
                    }
                }
            }
        }
    }
}

/// The count of the notes gets longer while he adds them.
#[test]
fn the_hundredth_note_never_moves_the_grid() {
    for width in (900..=1700).step_by(20) {
        let notes: Vec<_> = (0..100).map(|n| (60, 120 * n, 100)).collect();
        let tops = [&notes[..99], &notes[..]].map(|notes| {
            let mut roll = FastRoll::new(width as f32, notes);
            ruler_rect(&roll.frame(0.1, vec![])).top()
        });
        assert_eq!(tops[0], tops[1], "{width} px");
    }
}

/// A box at the right edge does not wrap by itself, and hid the key behind it.
#[test]
fn commit_groove_is_in_the_window_at_every_width() {
    for width in (1000..=1900).step_by(20) {
        let mut roll = FastRoll::new(width as f32, &[GUIDE]);
        let output = roll.frame(0.1, vec![]);
        let key = text_shape_center(&output, "COMMIT GROOVE").expect("the key");
        assert!(key.x + 50.0 < width as f32, "{width} px: {key:?}");
    }
}

/// The program stands still between the two clicks of a pair. They reach it
/// far apart, and were made close together.
#[test]
fn a_frame_that_takes_long_between_the_two_clicks_does_not_cost_the_note() {
    for both_in_one_frame in [true, false] {
        let mut roll = FastRoll::new(1400.0, &[GUIDE]);
        let pos = roll.cell(62, 3);
        roll.click(pos);
        if both_in_one_frame {
            roll.frame(0.5, vec![button(pos, true), button(pos, false)]);
        } else {
            roll.frame(0.5, vec![button(pos, true)]);
            roll.frame(0.03, vec![button(pos, false)]);
        }
        roll.frame(0.02, vec![]);
        assert_eq!(roll.made(), [(62, 3 * PPQ)], "{both_in_one_frame}");
    }
    // The same when nothing else keeps the window drawing.
    let mut roll = FastRoll::new(1400.0, &[GUIDE]);
    let pos = roll.cell(62, 3);
    roll.click(pos);
    for _ in 0..4 {
        roll.frame(0.033, vec![]);
    }
    roll.frame(0.4, vec![button(pos, true), button(pos, false)]);
    roll.frame(0.02, vec![]);
    assert_eq!(roll.made(), [(62, 3 * PPQ)]);
    // Two slow clicks with the program at ease are no double-click.
    let mut roll = FastRoll::new(1400.0, &[GUIDE]);
    let pos = roll.cell(62, 3);
    roll.click(pos);
    for _ in 0..10 {
        roll.frame(0.03, vec![]);
    }
    roll.click(pos);
    assert_eq!(roll.made(), []);
    // Nor are they when there was nothing to draw between them.
    let mut roll = FastRoll::new(1400.0, &[GUIDE]);
    let pos = roll.cell(62, 3);
    roll.click(pos);
    for _ in 0..16 {
        roll.frame(0.02, vec![]);
    }
    roll.frame(0.5, vec![Event::PointerMoved(pos)]);
    roll.click(pos);
    assert_eq!(roll.made(), []);
}

/// A computer that is slow all the time: every frame comes late. Two single
/// clicks stay two single clicks.
#[test]
fn slow_clicks_make_no_note_however_slow_the_frames_are() {
    for frame in [0.11, 0.15, 0.3, 0.5] {
        let mut roll = FastRoll::new(1400.0, &[GUIDE]);
        let pos = roll.cell(62, 3);
        // Something moves, so that every frame is due.
        roll.studio.playing = true;
        let wait = |roll: &mut FastRoll, seconds: f64| {
            for _ in 0..(seconds / frame).ceil() as usize {
                roll.frame(frame, vec![]);
            }
        };
        wait(&mut roll, 1.0);
        for _ in 0..2 {
            roll.frame(frame, vec![Event::PointerMoved(pos), button(pos, true)]);
            roll.frame(frame, vec![button(pos, false)]);
            wait(&mut roll, 2.0);
        }
        assert_eq!(roll.made(), [], "{frame} s a frame");
    }
    // One frame of a second that holds both: nobody knows how far apart they
    // were, and no note is better than one he did not ask for.
    let mut roll = FastRoll::new(1400.0, &[GUIDE]);
    let pos = roll.cell(62, 3);
    roll.studio.playing = true;
    roll.frame(0.03, vec![Event::PointerMoved(pos)]);
    let click = [button(pos, true), button(pos, false)];
    roll.frame(1.0, [click.clone(), click].concat());
    roll.frame(0.03, vec![]);
    assert_eq!(roll.made(), []);
}

// ------------------------------------------- a hand that does not hold still

/// The box that a drag on empty grid draws.
fn shows_box(output: &egui::FullOutput) -> bool {
    output.shapes.iter().any(|entry| {
        matches!(&entry.shape, egui::Shape::Rect(shape)
            if shape.fill == EG_COBALT.gamma_multiply(0.10))
    })
}

impl FastRoll {
    /// A double-click whose hand leaves for `away` with the button of the
    /// second click still down, which comes up `held` after it went down.
    /// `at_once` puts all of it in one picture. Whether a box showed.
    fn leaving(&mut self, pos: Pos2, away: Vec2, held: f64, at_once: bool) -> bool {
        self.click(pos);
        self.frame(0.067, vec![]);
        let way = [0.25, 0.5, 1.0].map(|part| Event::PointerMoved(pos + away * part));
        let mut boxed = false;
        if at_once {
            let mut events = vec![button(pos, true)];
            events.extend(way);
            events.push(button(pos + away, false));
            boxed |= shows_box(&self.frame(0.016, events));
        } else {
            boxed |= shows_box(&self.frame(0.016, vec![button(pos, true)]));
            let mut left = held;
            for step in way {
                boxed |= shows_box(&self.frame(0.016, vec![step]));
                left -= 0.016;
            }
            while left > 0.017 {
                boxed |= shows_box(&self.frame(0.016, vec![]));
                left -= 0.016;
            }
            boxed |= shows_box(&self.frame(left, vec![button(pos + away, false)]));
        }
        for _ in 0..3 {
            boxed |= shows_box(&self.frame(0.016, vec![]));
        }
        self.frame(1.0, vec![]);
        boxed
    }
}

/// His recording, 1 January 2027: the hand goes on to the next place while the
/// button is still down. Every such note was lost.
#[test]
fn a_double_click_counts_when_the_hand_leaves_before_it_lets_go() {
    // 8 and 21 points as his second loss, 98 as the box in his first.
    for away in [
        Vec2::new(8.0, 0.0),
        Vec2::new(20.0, 8.0),
        Vec2::new(86.0, 48.0),
    ] {
        for at_once in [false, true] {
            let mut roll = FastRoll::new(1400.0, &[GUIDE]);
            let pos = roll.cell(62, 3);
            let boxed = roll.leaving(pos, away, 0.066, at_once);
            assert!(!boxed, "{away:?}, at once: {at_once}");
            assert_eq!(roll.made(), [(62, 3 * PPQ)], "{away:?}, at once: {at_once}");
            assert_eq!(roll.studio.history.undo_len(), 1);
        }
    }
}

/// At a slow frame rate one frame holds the press and the way onto the next
/// note. The note there must neither take the click nor be dragged along.
#[test]
fn a_double_click_counts_when_the_mouse_is_on_a_note_by_then() {
    for up_in_the_same_frame in [true, false] {
        let mut roll = FastRoll::new(1400.0, &[GUIDE]);
        let pos = roll.cell(62, 3);
        let on_guide = roll.cell(GUIDE.0, GUIDE.1 / PPQ) + Vec2::new(-2.0, 0.0);
        let mut events = vec![Event::PointerMoved(pos), button(pos, true)];
        events.extend([button(pos, false), button(pos, true)]);
        if up_in_the_same_frame {
            events.extend([button(pos, false), Event::PointerMoved(on_guide)]);
            roll.frame(0.125, events);
        } else {
            events.push(Event::PointerMoved(on_guide));
            roll.frame(0.125, events);
            roll.frame(0.066, vec![Event::PointerMoved(on_guide)]);
            let off = on_guide + Vec2::new(40.0, 0.0);
            roll.frame(0.066, vec![Event::PointerMoved(off), button(off, false)]);
        }
        roll.frame(0.066, vec![]);
        assert_eq!(roll.made(), [(62, 3 * PPQ)], "{up_in_the_same_frame}");
        let added = roll.studio.piano_selected.expect("the new note is lit");
        let added = roll.studio.piano_note(added).unwrap();
        assert_eq!((added.pitch, added.start.ticks()), (62, 3 * PPQ));
        assert_eq!(roll.studio.history.undo_len(), 1, "{up_in_the_same_frame}");
    }
}

/// A hand that never stops: it is on its way to the next place when each second
/// button comes up, and other notes lie on that way.
#[test]
fn a_fast_hand_at_any_frame_rate_makes_every_note() {
    const OLD: [(u8, i64, i64); 7] = [
        GUIDE,
        (62, PPQ, 240),
        (62, 3 * PPQ, 240),
        (62, 5 * PPQ, 240),
        (59, PPQ, 240),
        (59, 3 * PPQ, 240),
        (59, 5 * PPQ, 240),
    ];
    let wanted: Vec<_> = [62, 59]
        .into_iter()
        .flat_map(|pitch| [0, 2, 4, 6].map(|beat| (pitch, beat)))
        .collect();
    for pairs_a_second in [5.0, 7.0, 10.0] {
        for frame in [0.016, 0.033, 0.066, 0.125, 0.2] {
            for phase in [0.0, 0.25, 0.5, 0.75] {
                let mut roll = FastRoll::new(1400.0, &OLD);
                let places: Vec<_> = wanted
                    .iter()
                    .map(|&(pitch, beat)| roll.cell(pitch, beat))
                    .collect();
                // What the hand does, each with its time.
                let mut hand = Vec::new();
                let period = 1.0 / pairs_a_second;
                for (index, &pos) in places.iter().enumerate() {
                    let start = index as f64 * period;
                    let next = *places.get(index + 1).unwrap_or(&(pos + Vec2::X * 200.0));
                    let leaving = pos + (next - pos).normalized() * 8.0;
                    hand.extend([
                        (start, Event::PointerMoved(pos)),
                        (start, button(pos, true)),
                        (start + 0.02, button(pos, false)),
                        (start + 0.04, button(pos, true)),
                        (start + 0.06, Event::PointerMoved(leaving)),
                        (start + 0.06, button(leaving, false)),
                    ]);
                    let rest = period - 0.06;
                    for step in 1..=20 {
                        let part = step as f32 / 21.0;
                        let time = start + 0.06 + rest * f64::from(part);
                        hand.push((time, Event::PointerMoved(leaving.lerp(next, part))));
                    }
                }
                let mut sent = 0;
                let mut time = frame * phase;
                while sent < hand.len() {
                    let due = hand[sent..]
                        .iter()
                        .take_while(|(at, _)| *at <= time)
                        .count();
                    let events = hand[sent..sent + due].iter().map(|(_, e)| e.clone());
                    roll.frame(frame, events.collect());
                    sent += due;
                    time += frame;
                }
                roll.frame(frame, vec![]);
                let how = format!("{pairs_a_second} a second, {frame} s a frame, {phase}");
                let made = clip_notes(&roll.studio, roll.clip);
                let missing: Vec<_> = wanted
                    .iter()
                    .filter(|&&(pitch, beat)| {
                        !made
                            .iter()
                            .any(|n| n.pitch == pitch && n.start.ticks() == beat * PPQ)
                    })
                    .collect();
                assert!(missing.is_empty(), "{how}: no note at {missing:?}");
                assert_eq!(made.len(), OLD.len() + wanted.len(), "{how}");
                assert_eq!(roll.studio.history.undo_len(), wanted.len(), "{how}");
            }
        }
    }
}

/// A box that he wants, begun on the spot that he has just clicked.
#[test]
fn a_slow_drag_right_after_a_click_still_selects() {
    for frame in [0.016, 0.066] {
        let mut roll = FastRoll::new(1400.0, &[GUIDE, (62, 5 * PPQ, 240)]);
        let pos = roll.cell(62, 3);
        let end = roll.cell(62, 6) + Vec2::new(0.0, 5.0);
        roll.click(pos);
        roll.frame(0.067, vec![button(pos, true)]);
        let mut boxed = false;
        let steps = (0.4 / frame) as usize;
        for step in 1..=steps {
            let at = pos.lerp(end, step as f32 / steps as f32);
            boxed |= shows_box(&roll.frame(frame, vec![Event::PointerMoved(at)]));
        }
        roll.frame(frame, vec![button(end, false)]);
        roll.frame(frame, vec![]);
        assert!(boxed, "{frame}");
        assert_eq!(roll.made(), [(62, 5 * PPQ)], "{frame}: no note was made");
        let lit: Vec<_> = roll.studio.piano_selection.iter().collect();
        assert_eq!(lit.len(), 1, "{frame}");
        assert_eq!(
            roll.studio.piano_note(*lit[0]).unwrap().start.ticks(),
            5 * PPQ
        );
    }
}

#[test]
fn escape_still_drops_a_box() {
    let mut roll = FastRoll::new(1400.0, &[GUIDE, (62, 5 * PPQ, 240)]);
    let pos = roll.cell(62, 3);
    let end = roll.cell(62, 6) + Vec2::new(0.0, 5.0);
    roll.frame(0.5, vec![Event::PointerMoved(pos), button(pos, true)]);
    roll.frame(0.3, vec![Event::PointerMoved(end)]);
    assert!(shows_box(&roll.frame(0.03, vec![])));
    let escape = key_event(Key::Escape, true, Modifiers::NONE);
    roll.frame(0.03, vec![escape]);
    assert!(!shows_box(
        &roll.frame(0.03, vec![Event::PointerMoved(pos)])
    ));
    assert!(!shows_box(
        &roll.frame(0.03, vec![Event::PointerMoved(end)])
    ));
    roll.frame(0.03, vec![button(end, false)]);
    assert_eq!(roll.made(), [(62, 5 * PPQ)]);
}

#[test]
fn a_note_is_still_dragged_right_after_a_click_on_it() {
    let mut roll = FastRoll::new(1400.0, &[GUIDE, (62, 3 * PPQ, PPQ)]);
    let pos = roll.cell(62, 3) + Vec2::new(30.0, 0.0);
    let end = pos + Vec2::new(184.0, 0.0);
    roll.click(pos);
    roll.frame(0.067, vec![button(pos, true)]);
    roll.frame(0.03, vec![Event::PointerMoved(pos + Vec2::new(92.0, 0.0))]);
    roll.frame(0.03, vec![Event::PointerMoved(end)]);
    roll.frame(0.03, vec![button(end, false)]);
    roll.frame(0.5, vec![]);
    assert_eq!(roll.made(), [(62, 5 * PPQ)], "the note moved two beats");
}

#[test]
fn a_click_on_a_note_and_then_beside_it_makes_no_note() {
    let mut roll = FastRoll::new(1400.0, &[GUIDE, (62, 3 * PPQ, PPQ)]);
    // The note is one beat wide, and `cell` is ten points into it.
    let edge = roll.cell(62, 3) + Vec2::new(82.0, 0.0);
    let beside = roll.cell(62, 4) + Vec2::new(-6.0, 0.0);
    assert!(beside.x - edge.x <= 6.0);
    roll.click(edge);
    roll.frame(0.05, vec![]);
    roll.click(beside);
    roll.frame(0.5, vec![]);
    assert_eq!(roll.made(), [(62, 3 * PPQ)]);
}

#[test]
fn a_press_on_something_above_the_grid_makes_no_note() {
    let mut roll = FastRoll::new(1400.0, &[GUIDE]);
    let pos = roll.cell(62, 3);
    let menu = Rect::from_center_size(pos, Vec2::splat(30.0));
    roll.above = Some((menu, egui::Order::Foreground));
    roll.frame(0.03, vec![]);
    roll.frame(0.03, vec![]);
    roll.double_click(pos, 0.5);
    assert!(!roll.leaving(pos, Vec2::new(86.0, 48.0), 0.066, false));
    assert_eq!(roll.made(), []);
}

/// In the app, the help of the grid can come up just where the next note goes.
/// The first click of the pair fell on it, and the note was lost.
#[test]
fn a_help_bubble_does_not_take_a_click_from_the_grid() {
    let mut roll = FastRoll::new(1400.0, &[GUIDE]);
    let pos = roll.cell(62, 3);
    let bubble = Rect::from_center_size(pos, Vec2::new(300.0, 40.0));
    roll.above = Some((bubble, egui::Order::Tooltip));
    roll.frame(0.03, vec![]);
    roll.frame(0.03, vec![]);
    roll.double_click(pos, 0.5);
    assert_eq!(roll.made(), [(62, 3 * PPQ)]);
}
