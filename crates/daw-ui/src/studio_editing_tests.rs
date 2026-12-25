// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn note(start: i64, duration: i64) -> MidiNote {
    MidiNote {
        expression: None,
        step: Default::default(),
        pitch: 60,
        start: MusicalTime::from_ticks(start),
        duration: MusicalTime::from_ticks(duration),
        velocity: 100,
        muted: false,
    }
}

#[test]
fn notes_past_a_trimmed_clip_end_are_not_visible() {
    let clip = 4 * PPQ;
    assert_eq!(visible_note_span(&note(0, PPQ), clip), Some((0, PPQ)));
    assert_eq!(
        visible_note_span(&note(4 * PPQ, PPQ), clip),
        None,
        "starts at the end"
    );
    assert_eq!(
        visible_note_span(&note(6 * PPQ, PPQ), clip),
        None,
        "fully hidden"
    );
    assert_eq!(
        visible_note_span(&note(3 * PPQ, 2 * PPQ), clip),
        Some((3 * PPQ, 4 * PPQ)),
        "crossing note is cut at the clip edge"
    );
    assert_eq!(visible_note_span(&note(0, 0), clip), None);
    assert_eq!(
        visible_note_span(&note(-PPQ, 2 * PPQ), clip),
        None,
        "a note hidden by a left trim is silent, so it is not shown"
    );
}

#[test]
fn piano_edits_do_not_regrow_a_trimmed_clip_from_hidden_notes() {
    // The clip was trimmed to one bar while a hidden note sits in bar 3.
    let trimmed = 4 * PPQ;
    assert_eq!(
        clip_ticks_after_note_edit(trimmed, Some(&note(PPQ, PPQ))),
        trimmed
    );
    assert_eq!(clip_ticks_after_note_edit(trimmed, None), trimmed);
    // Drawing a note past the end does grow the clip to hold it.
    assert_eq!(
        clip_ticks_after_note_edit(trimmed, Some(&note(4 * PPQ, PPQ))),
        5 * PPQ
    );
}

#[test]
fn record_arm_drives_the_rec_target_and_audio_arms_are_independent() {
    let mut tracks = vec![
        Track::new(1, "Vox", TrackKind::Audio),
        Track::new(2, "Keys", TrackKind::Midi),
        Track::new(3, "Bus", TrackKind::Group),
    ];
    // Nothing armed: REC falls back to the selected recordable track.
    assert_eq!(record_target_track(&tracks, Some(2)), Some(2));
    assert_eq!(
        record_target_track(&tracks, Some(3)),
        None,
        "groups cannot record"
    );
    toggle_track_arm(&mut tracks, 1);
    assert!(tracks[0].armed);
    assert_eq!(
        record_target_track(&tracks, Some(2)),
        Some(1),
        "arm wins over selection"
    );
    // 2026-11-30 (maturity 6): audio arms are independent so several
    // inputs can be monitored at once; previously arming was exclusive.
    toggle_track_arm(&mut tracks, 2);
    assert!(
        tracks[0].armed && tracks[1].armed,
        "audio arm stays when MIDI arms"
    );
    assert_eq!(
        record_target_track(&tracks, Some(2)),
        Some(2),
        "selected armed track records"
    );
    toggle_track_arm(&mut tracks, 2);
    assert!(tracks[0].armed && !tracks[1].armed, "second press disarms");
    toggle_track_arm(&mut tracks, 1);
    assert!(tracks.iter().all(|track| !track.armed));
    toggle_track_arm(&mut tracks, 3);
    assert!(!tracks[2].armed, "group tracks have no arm");
}

#[test]
fn armed_flag_round_trips_and_old_projects_load_unarmed() {
    let mut track = Track::new(1, "Vox", TrackKind::Audio);
    let old = serde_json::to_string(&track).unwrap();
    assert!(
        !old.contains("armed"),
        "unarmed tracks keep the old JSON shape"
    );
    track.armed = true;
    let json = serde_json::to_string(&track).unwrap();
    let back: Track = serde_json::from_str(&json).unwrap();
    assert!(back.armed);
    let legacy: Track = serde_json::from_str(&old).unwrap();
    assert!(!legacy.armed);
}

#[test]
fn detail_height_clamp_keeps_any_in_range_value() {
    assert_eq!(clamp_detail_height(150.0, 700.0), 150.0);
    assert_eq!(clamp_detail_height(20.0, 700.0), DETAIL_MIN_HEIGHT);
    assert_eq!(clamp_detail_height(900.0, 700.0), 700.0);
    assert_eq!(clamp_detail_height(f32::NAN, 700.0), DETAIL_DEFAULT_HEIGHT);
    assert!(detail_max_height(940.0) >= 700.0);
}

/// Owner report 2026-11-29: opening an audio clip made the bottom panel
/// fight the resize and return to about a third of the window. Drag it
/// small, then show every editor tab; the boundary must not move.
#[test]
fn bottom_panel_keeps_a_small_dragged_height_on_every_tab() {
    use egui::{Event, PointerButton, RawInput};
    let ctx = eg_test_context();
    let creation = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut studio = Studio::new(&creation, None);
    studio.add_audio_track();
    let track_id = studio.selected_track.unwrap();
    let clip_id = 9_000;
    studio
        .project
        .track_mut(track_id)
        .unwrap()
        .clips
        .push(Clip {
            id: clip_id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Audio(AudioClip {
                source: "missing-take.wav".into(),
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
            }),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
    let frame = |studio: &mut Studio, events: Vec<Event>| {
        let mut top = 0.0;
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 940.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                studio.detail_panel(ctx);
                top = ctx.available_rect().max.y;
            },
        );
        top
    };
    let original = frame(&mut studio, vec![]);
    let grip = Pos2::new(700.0, original + 6.0);
    frame(&mut studio, vec![Event::PointerMoved(grip)]);
    frame(
        &mut studio,
        vec![Event::PointerButton {
            pos: grip,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        }],
    );
    let lower = grip + Vec2::new(0.0, 160.0);
    frame(&mut studio, vec![Event::PointerMoved(lower)]);
    frame(
        &mut studio,
        vec![Event::PointerButton {
            pos: lower,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        }],
    );
    let dragged = frame(&mut studio, vec![]);
    assert!(
        dragged > original + 120.0,
        "drag did not shrink the panel: {original} -> {dragged}"
    );
    studio.selected_clip = Some(clip_id);
    for detail in [Detail::Clip, Detail::Channel, Detail::Mixer, Detail::Clip] {
        studio.detail = detail;
        for _ in 0..20 {
            let top = frame(&mut studio, vec![]);
            assert!(
                (top - dragged).abs() < 1.0,
                "panel snapped back on a tab: dragged={dragged} now={top}"
            );
        }
    }
}

#[test]
fn grid_offers_four_bars_to_a_256th_and_follows_the_meter() {
    let bar = 4 * PPQ;
    let ticks: Vec<i64> = ARRANGE_GRIDS.iter().map(|g| g.ticks(bar)).collect();
    assert_eq!(
        ticks,
        vec![
            16 * PPQ,
            8 * PPQ,
            4 * PPQ,
            2 * PPQ,
            PPQ,
            PPQ / 2,
            PPQ / 4,
            PPQ / 8,
            PPQ / 16,
            PPQ / 32,
            PPQ / 64
        ]
    );
    assert!(ticks.windows(2).all(|w| w[0] > w[1]), "coarsest to finest");
    // 6/8: a bar is three quarter notes.
    assert_eq!(ArrangeGrid::Bar.ticks(3 * PPQ), 3 * PPQ);
    assert_eq!(ArrangeGrid::FourBars.ticks(3 * PPQ), 12 * PPQ);
    assert_eq!(ARRANGE_GRIDS.first().unwrap().label(), "4 bars");
    assert_eq!(ARRANGE_GRIDS.last().unwrap().label(), "1/256");
}

#[test]
fn moves_land_on_the_grid_and_snap_off_is_free() {
    let bar = 4 * PPQ;
    assert_eq!(snap_to_grid(PPQ + 7, true, PPQ / 8), PPQ);
    assert_eq!(
        snap_to_grid(3 * PPQ, true, bar),
        bar,
        "rounds to the nearest bar"
    );
    assert_eq!(snap_to_grid(PPQ + 7, false, bar), PPQ + 7);
    // An off-grid clip at 1.1 beats dragged right by ~one bar lands on bar 2.
    let anchor = PPQ + PPQ / 10;
    assert_eq!(anchor + grid_move_delta(anchor, bar - 30, true, bar), bar);
    assert_eq!(grid_move_delta(anchor, 13, false, bar), 13);
    assert_eq!(
        anchor + grid_move_delta(anchor, -10 * bar, true, bar),
        0,
        "never before zero"
    );
}

#[test]
fn keyboard_bar_nudges_follow_a_seven_eight_change() {
    let (mut studio, clip) = studio_with_clip();
    studio.snap = true;
    studio
        .project
        .meter_changes
        .push((1, TimeSignature::new(7, 8).unwrap()));
    let initial = clip_start(&studio, clip);
    studio.move_arrangement_selection(4 * PPQ - initial);
    assert_eq!(clip_start(&studio, clip), 4 * PPQ);
    assert!(studio.nudge_selected_clips(1, true));
    assert_eq!(clip_start(&studio, clip), 4 * PPQ + 7 * PPQ / 2);
    assert!(studio.nudge_selected_clips(-1, true));
    assert_eq!(clip_start(&studio, clip), 4 * PPQ);
    assert!(studio.nudge_selected_clips(-1, true));
    assert_eq!(clip_start(&studio, clip), 0);
}

#[test]
fn grid_menu_choices_set_spacing_and_toggle_snap() {
    let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
    let mut studio = Studio::new(&creation, None);
    studio.apply_grid_choice(GridChoice::SnapOff);
    assert!(!studio.snap);
    studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::TwoBars));
    assert!(studio.snap);
    assert_eq!(studio.arrange_grid_ticks(), 2 * studio.bar_ticks());
}

#[test]
fn keyboard_steps_land_on_the_next_grid_line() {
    let q = PPQ;
    assert_eq!(next_grid_tick(0, 1, q), q);
    assert_eq!(next_grid_tick(q, 1, q), 2 * q);
    assert_eq!(
        next_grid_tick(q + 10, 1, q),
        2 * q,
        "off-grid goes to the next line"
    );
    assert_eq!(
        next_grid_tick(q + 10, -1, q),
        q,
        "and back to the previous line"
    );
    assert_eq!(next_grid_tick(2 * q, -1, q), q);
    assert_eq!(next_grid_tick(0, -1, q), 0, "never before the start");
}

fn studio_with_clip() -> (Studio, u64) {
    let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
    let mut studio = Studio::new(&creation, None);
    studio.view = View::Arrangement;
    let (track, clip) = studio
        .project
        .tracks
        .iter()
        .find_map(|track| track.clips.first().map(|clip| (track.id, clip.id)))
        .unwrap();
    studio.select_arrangement_clip(track, clip, false, false);
    (studio, clip)
}

fn clip_start(studio: &Studio, id: u64) -> i64 {
    studio
        .project
        .tracks
        .iter()
        .flat_map(|t| &t.clips)
        .find(|clip| clip.id == id)
        .unwrap()
        .start
        .ticks()
}

#[test]
fn grid_selector_steps_through_all_eleven_resolutions_in_order() {
    let (mut studio, _) = studio_with_clip();
    studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::FourBars));
    let mut seen = vec![studio.grid];
    for _ in 0..10 {
        studio.step_arrange_grid(true);
        seen.push(studio.grid);
    }
    assert_eq!(
        seen,
        ARRANGE_GRIDS.to_vec(),
        "finer walks 4 bars down to 1/256"
    );
    studio.step_arrange_grid(true);
    assert_eq!(
        studio.grid,
        ArrangeGrid::TwoFiftySixth,
        "finer stops at 1/256"
    );
    for expected in ARRANGE_GRIDS.iter().rev().skip(1) {
        studio.step_arrange_grid(false);
        assert_eq!(studio.grid, *expected);
    }
    studio.step_arrange_grid(false);
    assert_eq!(
        studio.grid,
        ArrangeGrid::FourBars,
        "coarser stops at 4 bars"
    );
    // Stepping goes through apply_grid_choice: snap on, same status.
    studio.apply_grid_choice(GridChoice::SnapOff);
    studio.step_arrange_grid(true);
    assert!(studio.snap);
    assert_eq!(studio.status, "grid 2 bars • snap on");
    // Readout labels and the preference words round-trip.
    let lcd: Vec<&str> = ARRANGE_GRIDS.iter().map(|grid| grid.lcd_label()).collect();
    assert_eq!(
        lcd,
        [
            "4BAR", "2BAR", "1BAR", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64", "1/128", "1/256"
        ]
    );
    for text in ["1/64", "1/128", "1/256"] {
        assert!(
            eg_dot_matrix_width(text, 2.0) <= 64.0 - 4.0,
            "{text} fits the LCD"
        );
    }
    for grid in ARRANGE_GRIDS {
        assert_eq!(ArrangeGrid::parse(grid.key()), Some(grid));
    }
    assert_eq!(ArrangeGrid::parse("nonsense"), None);
}

#[test]
fn precision_adaptive_thresholds_and_fixed_bypass() {
    use EditDivision as D;
    for (px, expected) in [
        (47.99, D::Sixteenth),
        (48.0, D::ThirtySecond),
        (96.0, D::SixtyFourth),
        (192.0, D::OneTwentyEighth),
        (383.99, D::OneTwentyEighth),
        (384.0, D::TwoFiftySixth),
    ] {
        assert_eq!(adaptive_note_division(px, D::Half), Some(expected), "{px}");
    }
    assert_eq!(adaptive_note_division(20.0, D::Quarter), Some(D::Eighth));
    assert_eq!(adaptive_note_division(8.0, D::Half), Some(D::Quarter));
    assert_eq!(adaptive_note_division(2.0, D::Half), None);

    let (mut studio, _) = studio_with_clip();
    // Defaults, and old preference words still parse.
    assert_eq!(studio.arrange_grid_mode, EditorGridMode::Fixed);
    assert_eq!(studio.piano_grid_mode, EditorGridMode::Fixed);
    assert_eq!(studio.effective_piano_division(), D::Sixteenth);
    assert!(studio.piano_snap);
    for old in ["4bars", "2bars", "bar", "1/2", "1/4", "1/8", "1/16", "1/32"] {
        assert!(ArrangeGrid::parse(old).is_some(), "{old}");
    }
    assert_eq!(EditorGridMode::parse(""), EditorGridMode::Fixed);
    assert_eq!(EditorGridMode::parse("garbage"), EditorGridMode::Fixed);
    assert_eq!(
        EditorGridMode::parse("adaptive\n"),
        EditorGridMode::Adaptive
    );
    // Fixed 1/256 at 56 px keeps its quantum: 38 -> 45, SNAP off keeps 38.
    studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::TwoFiftySixth));
    studio.zoom = 56.0;
    let (signature, changes) = (
        studio.project.time_signature,
        studio.project.meter_changes.clone(),
    );
    let grid = studio.effective_arrange_grid();
    assert_eq!(grid, ArrangeGrid::TwoFiftySixth);
    assert_eq!(snap_timeline_tick(signature, &changes, grid, true, 38), 45);
    assert_eq!(snap_timeline_tick(signature, &changes, grid, false, 38), 38);
    assert_eq!(
        grid_paint_stride(grid.ticks(studio.bar_ticks()), 56.0),
        7,
        "paint thins, snap does not"
    );
    // Adaptive follows zoom and keeps the fixed choice; zoom, mode and
    // grid alone neither dirty the project nor touch history.
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    let (before, revision, dirty) = (
        studio.project.clone(),
        studio.history.revision(),
        studio.dirty,
    );
    studio.arrange_grid_mode = EditorGridMode::Adaptive;
    for (zoom, expected) in [
        (8.0, ArrangeGrid::Quarter),
        (47.99, ArrangeGrid::Sixteenth),
        (48.0, ArrangeGrid::ThirtySecond),
        (512.0, ArrangeGrid::TwoFiftySixth),
    ] {
        studio.zoom = zoom;
        assert_eq!(studio.effective_arrange_grid(), expected, "zoom {zoom}");
    }
    assert_eq!(
        studio.grid,
        ArrangeGrid::TwoFiftySixth,
        "adaptive keeps the fixed choice"
    );
    studio.piano_grid_mode = EditorGridMode::Adaptive;
    studio.piano_zoom = 20.0;
    assert_eq!(studio.effective_piano_division(), D::Eighth);
    studio.piano_zoom = 512.0;
    assert_eq!(studio.effective_piano_division(), D::TwoFiftySixth);
    assert_eq!(studio.piano_edit_division, D::Sixteenth);
    assert_eq!(studio.project, before);
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(studio.dirty, dirty);
    // Picking a legacy spacing explicitly returns to Fixed.
    studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::Eighth));
    assert_eq!(studio.arrange_grid_mode, EditorGridMode::Fixed);
    // Piano: finer choices never overwrite the legacy field; legacy ones do.
    studio.choose_piano_division(D::SixtyFourth);
    assert_eq!(
        (studio.piano_edit_division, studio.piano_grid),
        (D::SixtyFourth, PianoGrid::Sixteenth)
    );
    assert_eq!(studio.effective_piano_division(), D::SixtyFourth);
    studio.choose_piano_division(D::Eighth);
    assert_eq!(studio.piano_grid, PianoGrid::Eighth);
    // Zoom bounds.
    assert_eq!(ARRANGE_ZOOM, (8.0, 512.0));
    assert_eq!(PIANO_ZOOM, (20.0, 512.0));
}

#[test]
fn precision_arrangement_lattice_follows_meter_boundaries() {
    let initial = TimeSignature::default();
    let changes = [
        (1, TimeSignature::new(6, 8).unwrap()),
        (2, TimeSignature::new(7, 8).unwrap()),
    ];
    let bounds = |grid, tick| arrangement_grid_bounds(initial, &changes, grid, tick);
    let bar_edges: Vec<i64> = [0, 3840, 6720, 10080].to_vec();
    for window in bar_edges.windows(2) {
        assert_eq!(bounds(ArrangeGrid::Bar, window[0]), (window[0], window[1]));
        assert_eq!(
            bounds(ArrangeGrid::Bar, window[1] - 1),
            (window[0], window[1])
        );
    }
    assert_eq!(bounds(ArrangeGrid::SixtyFourth, 6719), (6660, 6720));
    assert_eq!(bounds(ArrangeGrid::SixtyFourth, 6720), (6720, 6780));
    // A fixed quarter in 7/8 keeps the short last cell and reaches the bar line.
    assert_eq!(
        bounds(ArrangeGrid::Quarter, 6720 + 3 * 960 + 10),
        (9600, 10080)
    );
    assert_eq!(bounds(ArrangeGrid::TwoBars, 6720).0, 6720);
    assert_eq!(bounds(ArrangeGrid::TwoBars, 100).0, 0);
    assert_eq!(bounds(ArrangeGrid::TwoBars, 100).1, 6720);
    // Equal distance snaps later; no-change odd meters use the same lattice.
    let snap = |tick| snap_timeline_tick(initial, &changes, ArrangeGrid::Bar, true, tick);
    assert_eq!(snap(1920), 3840);
    let seven_eight = TimeSignature::new(7, 8).unwrap();
    let bar = daw_core::meter::bar_ticks(seven_eight);
    assert_eq!(bar, 3360);
    // Quarter lines restart at each real bar start, so bar 2 begins on a line.
    assert_eq!(
        snap_timeline_tick(seven_eight, &[], ArrangeGrid::Quarter, true, bar + 100),
        bar
    );
    assert_eq!(
        snap_timeline_tick(seven_eight, &[], ArrangeGrid::Quarter, true, bar - 100),
        bar
    );
    assert_eq!(
        snap_timeline_tick(seven_eight, &[], ArrangeGrid::Quarter, false, bar - 100),
        bar - 100
    );
    // Domain limit saturates instead of overflowing.
    let (left, right) = arrangement_grid_bounds(initial, &[], ArrangeGrid::Sixteenth, i64::MAX / 2);
    assert!(left <= i64::MAX / 2 && right >= left);
}

#[test]
fn precision_viewport_and_drag_stay_local() {
    let px = 512.0;
    for left_tick in [0_i64, 4_800_000] {
        // Anchor the visible left edge at x = 100 for this tick.
        let left_x = 100.0_f32;
        let width = 960.0_f32;
        let last_tick = left_tick + (f64::from(width) / f64::from(px) * PPQ as f64) as i64;
        assert_eq!(last_tick - left_tick, 1800);
        let marks = grid_ticks_in_range(left_tick, last_tick, 15, 1);
        assert_eq!(marks.len(), 121, "left tick {left_tick}");
        assert!(
            marks
                .iter()
                .all(|t| t % 15 == 0 && (left_tick..=last_tick).contains(t))
        );
        // Geometry is independent of the song length.
        assert_eq!(grid_ticks_in_range(left_tick, last_tick, 15, 1), marks);
        // One-tick round trip at the start and near the right edge.
        for tick in [left_tick, left_tick + 1, last_tick - 1] {
            let x = tick_x(left_x, left_tick, tick, px);
            assert!((x - left_x - (tick - left_tick) as f32 * px / PPQ as f32).abs() < 0.01);
            assert_eq!(x_tick(left_x, left_tick, x, px), tick);
        }
        assert_eq!(
            x_tick(left_x, left_tick, left_x - 5000.0, px),
            (left_tick - 9375).max(0)
        );
    }
    // Viewport range at a far scroll offset, both editors' zoom limits.
    let origin = 140.0_f32;
    assert_eq!(
        viewport_tick_range(origin, 960.0, origin, 512.0, i64::MAX),
        (0, 1800)
    );
    let (a, b) = viewport_tick_range(origin + 2_560_000.0, 960.0, origin, 512.0, 10_000_000);
    assert_eq!(a, 4_800_000);
    assert!((b - a - 1800).abs() <= 1, "{a} {b}");
    // The arrangement dots over a far window equal those at the start
    // by count and spacing, however long the song is.
    let initial = TimeSignature::default();
    let far = |first: i64| {
        let bars: Vec<_> =
            daw_core::meter::bars_in_tick_range(&[], initial, first, first + 1800).collect();
        grid_dot_ticks(
            &bars,
            ArrangeGrid::TwoFiftySixth,
            512.0,
            first,
            first + 1800,
        )
        .len()
    };
    assert_eq!(far(0), far(4_800_000));
    assert!(far(4_800_000) <= 125);
    // Zoom clamps to the new finite bounds.
    assert_eq!(zoom_by(300.0, 4.0, ARRANGE_ZOOM), 512.0);
    assert_eq!(zoom_by(30.0, 100.0, PIANO_ZOOM), 512.0);
    assert_eq!(zoom_by(30.0, 0.01, PIANO_ZOOM), 20.0);
    // Anchor stays within one tick through a zoom in each editor.
    for (old, new, origin_px) in [(56.0_f32, 512.0_f32, 140.0_f32), (92.0, 512.0, 58.0)] {
        // A long project: the view starts at tick 4,800,000.
        let scroll = 4_800_000.0_f32 / PPQ as f32 * old;
        let anchor = 300.0_f32;
        let before = x_tick(0.0, 0, scroll + anchor - origin_px, old);
        let next = zoom_anchor_offset(old, new, origin_px, scroll, anchor);
        let after = x_tick(0.0, 0, next + anchor - origin_px, new);
        assert!((after - before).abs() <= 1, "{before} {after}");
    }
}

#[test]
fn precision_gesture_snap_is_frozen_for_the_whole_drag() {
    let (mut studio, id) = studio_with_clip();
    let start = clip_start(&studio, id);
    assert_eq!(start % 60, 0);
    studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::SixtyFourth));
    studio.zoom = 56.0;
    // The drag starts here: q60 at 56 px per quarter.
    let snap = studio.arrange_gesture_snap(0.0, 140.0);
    studio.arrange_drag.start_clip(0.0, snap, None);
    // Mid-drag the grid becomes q15 and the zoom changes.
    studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::TwoFiftySixth));
    studio.zoom = 512.0;
    // 36 ticks of raw displacement at the frozen scale still commits 60.
    let pixels = 36.0 * 56.0 / PPQ as f32;
    assert_eq!(studio.arrangement_move_delta(pixels), 60);
    // Without the frozen snapshot the live parameters would give 45 or 0.
    studio.arrange_drag.release_clip_snap();
    assert_ne!(studio.arrangement_move_delta(pixels), 60);
    // Zero displacement never snaps an off-grid clip.
    assert_eq!(studio.arrangement_move_delta(0.0), 0);
    // Escape and lost pointer clear every piece of gesture state.
    let snap = studio.arrange_gesture_snap(0.0, 0.0);
    studio.arrange_drag.start_clip(10.0, snap, None);
    studio.arrange_drag.drag_clip(id, 4.0);
    studio.arrange_drag.cancel_clip();
    assert!(studio.arrange_drag.clip_snap().is_none() && !studio.arrange_drag.clip_drag_started());
    assert!(studio.arrange_drag.move_preview().is_none());
    assert_eq!(clip_start(&studio, id), start, "canceling moves nothing");
}

#[test]
fn arrange_grid_mode_persists_and_defaults_to_fixed() {
    let dir = std::env::temp_dir().join(format!("rusty-grid-mode-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (mut studio, _) = studio_with_clip();
    studio.settings.config_dir = Some(dir.clone());
    studio.set_arrange_grid_mode(EditorGridMode::Adaptive);
    let saved = read_pref(Some(&dir), EditorGridMode::FILE).unwrap();
    assert_eq!(EditorGridMode::parse(&saved), EditorGridMode::Adaptive);
    studio.set_arrange_grid_mode(EditorGridMode::Fixed);
    assert_eq!(
        EditorGridMode::parse(&read_pref(Some(&dir), EditorGridMode::FILE).unwrap()),
        EditorGridMode::Fixed
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn paint_stride_thins_dense_grids_but_never_changes_the_quantum() {
    // 56 px per beat: a 1/16 is 14 px, painted every cell.
    assert_eq!(grid_paint_stride(PPQ / 4, 56.0), 1);
    // 1/256 at 56 px is 0.875 px per cell: every 7th cell is painted.
    assert_eq!(grid_paint_stride(PPQ / 64, 56.0), 7);
    assert_eq!(grid_paint_stride(PPQ / 8, 8.0), 6);
    let four_four = [(0, 0, TimeSignature::default())];
    let dots = grid_dot_ticks(&four_four, ArrangeGrid::TwoFiftySixth, 56.0, 0, 4 * PPQ);
    assert_eq!(dots[0], 7 * 15);
    assert!(dots.windows(2).all(|w| w[1] - w[0] == 105));
    // Bar grids paint no dots; odd bars restart at their own start.
    assert!(grid_dot_ticks(&four_four, ArrangeGrid::Bar, 56.0, 0, 4 * PPQ).is_empty());
    let seven_eight = TimeSignature::new(7, 8).unwrap();
    let bars = [(0, 0, seven_eight), (1, 3360, seven_eight)];
    let dots = grid_dot_ticks(&bars, ArrangeGrid::Quarter, 56.0, 0, 7000);
    assert_eq!(
        dots,
        vec![960, 1920, 2880, 3360 + 960, 3360 + 1920, 3360 + 2880]
    );
}

#[test]
fn grid_change_never_changes_project() {
    let (mut studio, _) = studio_with_clip();
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection.clone(), false);
    let before = studio.project.clone();
    let revision = studio.history.revision();
    studio.step_arrange_grid(true);
    studio.step_arrange_grid(false);
    studio.step_arrange_grid(false);
    studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::Bar));
    studio.apply_grid_choice(GridChoice::SnapOff);
    studio.snap = !studio.snap;
    studio
        .history
        .observe(&mut studio.project, selection, false);
    assert_eq!(studio.project, before);
    assert_eq!(studio.history.revision(), revision, "no edit detected");
    assert!(!studio.history.can_undo(), "no undo entry");
}

#[test]
fn snap_uses_selected_grid_for_clip_moves() {
    let (mut studio, clip) = studio_with_clip();
    let bar = studio.bar_ticks();
    studio
        .project
        .tracks
        .iter_mut()
        .flat_map(|t| &mut t.clips)
        .find(|c| c.id == clip)
        .unwrap()
        .start = MusicalTime::from_ticks(PPQ + 37);
    studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::Bar));
    studio.zoom = 56.0;
    // Drag right by a bit more than one bar's worth of pixels.
    let pixels = 4.3 * studio.zoom;
    studio.move_arrangement_selection(studio.arrangement_move_delta(pixels));
    assert_eq!(clip_start(&studio, clip), bar, "lands on bar 2");
    // A 1/4 grid lands the same drag on a beat instead.
    studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::Quarter));
    studio.move_arrangement_selection(studio.arrangement_move_delta(1.4 * studio.zoom));
    assert_eq!(clip_start(&studio, clip), bar + PPQ);
}

#[test]
fn arrow_keys_move_the_selected_clip_by_the_chosen_grid() {
    let (mut studio, clip) = studio_with_clip();
    let start = clip_start(&studio, clip);
    studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::Quarter));
    assert!(studio.nudge_selected_clips(1, false));
    assert_eq!(clip_start(&studio, clip), next_grid_tick(start, 1, PPQ));
    let bar = studio.bar_ticks();
    let before = clip_start(&studio, clip);
    assert!(studio.nudge_selected_clips(1, true), "shift moves a bar");
    assert_eq!(clip_start(&studio, clip), next_grid_tick(before, 1, bar));
    studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::ThirtySecond));
    let before = clip_start(&studio, clip);
    studio.nudge_selected_clips(-1, false);
    assert_eq!(clip_start(&studio, clip), before - PPQ / 8);
    // Snap off: exact step, no rounding to a line.
    studio
        .project
        .tracks
        .iter_mut()
        .flat_map(|t| &mut t.clips)
        .find(|c| c.id == clip)
        .unwrap()
        .start = MusicalTime::from_ticks(PPQ + 3);
    studio.apply_grid_choice(GridChoice::SnapOff);
    studio.nudge_selected_clips(1, false);
    assert_eq!(clip_start(&studio, clip), PPQ + 3 + PPQ / 8);
    studio.clear_arrangement_selection();
    assert!(
        !studio.nudge_selected_clips(1, false),
        "no selection: arrows seek instead"
    );
}

#[test]
fn arrow_up_down_moves_clips_between_tracks_of_the_same_kind() {
    let mut tracks = vec![
        Track::new(1, "A1", TrackKind::Audio),
        Track::new(2, "M1", TrackKind::Midi),
        Track::new(3, "A2", TrackKind::Audio),
        Track::new(4, "G", TrackKind::Group),
    ];
    assert_eq!(
        adjacent_compatible_track(&tracks, 0, 1),
        Some(2),
        "skips the MIDI track"
    );
    assert_eq!(adjacent_compatible_track(&tracks, 2, -1), Some(0));
    assert_eq!(adjacent_compatible_track(&tracks, 2, 1), None);
    assert_eq!(adjacent_compatible_track(&tracks, 1, -1), None);
    tracks.push(Track::new(5, "M2", TrackKind::Midi));
    assert_eq!(adjacent_compatible_track(&tracks, 1, 1), Some(4));

    let (mut studio, clip) = studio_with_clip();
    let from = studio
        .project
        .tracks
        .iter()
        .position(|t| t.clips.iter().any(|c| c.id == clip))
        .unwrap();
    let expected = adjacent_compatible_track(&studio.project.tracks, from, 1);
    studio.move_selected_clips_vertically(1);
    let now = studio
        .project
        .tracks
        .iter()
        .position(|t| t.clips.iter().any(|c| c.id == clip));
    assert_eq!(now, Some(expected.unwrap_or(from)));
}

#[test]
fn brief201_vertical_move_rejects_frozen_sources_and_destinations_atomically() {
    for frozen in [0, 3] {
        let (mut studio, _) = studio_with_clip();
        let template = studio.project.tracks[0].clips[0].clone();
        studio.project.tracks = (0..4)
            .map(|index| Track::new(index + 1, format!("Track {index}"), TrackKind::Midi))
            .collect();
        for index in [0, 2] {
            studio.project.tracks[index].clips.push(Clip {
                id: 20 + index as u64,
                ..template.clone()
            });
        }
        studio.project.tracks[frozen].frozen = Some(daw_core::FrozenRender {
            path: "unused.wav".into(),
            frames: 1,
        });
        studio.select_arrangement_clip(1, 20, false, false);
        studio.select_arrangement_clip(3, 22, true, false);
        let before = studio.project.clone();
        let undo = studio.history.undo_len();

        assert!(studio.move_selected_clips_vertically(1));
        assert_eq!(studio.project, before);
        assert_eq!(studio.history.undo_len(), undo);
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with("unfreeze"))
        );
    }
}

fn ids(tracks: &[Track]) -> Vec<u64> {
    tracks.iter().map(|track| track.id).collect()
}

#[test]
fn dragging_tracks_reorders_them_and_keeps_a_block_together() {
    let make = || {
        (1..=5)
            .map(|id| Track::new(id, format!("T{id}"), TrackKind::Midi))
            .collect::<Vec<_>>()
    };
    let mut tracks = make();
    assert!(reorder_tracks(&mut tracks, &[1], 3));
    assert_eq!(
        ids(&tracks),
        vec![2, 3, 1, 4, 5],
        "down: lands before the old 4th row"
    );
    let mut tracks = make();
    assert!(reorder_tracks(&mut tracks, &[5], 0));
    assert_eq!(ids(&tracks), vec![5, 1, 2, 3, 4], "to the top");
    let mut tracks = make();
    assert!(reorder_tracks(&mut tracks, &[2, 4], 5));
    assert_eq!(
        ids(&tracks),
        vec![1, 3, 5, 2, 4],
        "a multi-selection moves as a block"
    );
    let mut tracks = make();
    assert!(
        !reorder_tracks(&mut tracks, &[3], 3),
        "dropping in place changes nothing"
    );
    assert!(!reorder_tracks(&mut tracks, &[3], 2));
    assert_eq!(ids(&tracks), vec![1, 2, 3, 4, 5]);
}

#[test]
fn insertion_index_and_rubber_band_follow_row_geometry() {
    let rows = [(1, 0.0, 100.0), (2, 100.0, 200.0), (3, 200.0, 260.0)];
    assert_eq!(track_insertion_index(&rows, -5.0), 0);
    assert_eq!(track_insertion_index(&rows, 60.0), 1);
    assert_eq!(track_insertion_index(&rows, 149.0), 1);
    assert_eq!(track_insertion_index(&rows, 151.0), 2);
    assert_eq!(track_insertion_index(&rows, 999.0), 3);
    assert_eq!(
        tracks_in_band(&rows, 150.0, 90.0),
        vec![1, 2],
        "either drag direction"
    );
    assert_eq!(
        tracks_in_band(&rows, -50.0, 900.0),
        vec![1, 2, 3],
        "select all"
    );
    assert!(tracks_in_band(&rows, 300.0, 400.0).is_empty());
}

#[test]
fn header_clicks_and_band_selection_build_a_track_selection() {
    let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
    let mut studio = Studio::new(&creation, None);
    let all = ids(&studio.project.tracks);
    studio.click_track_header(all[0], false);
    studio.click_track_header(all[1], true);
    assert_eq!(studio.selected_tracks, vec![all[0], all[1]]);
    studio.click_track_header(all[0], true);
    assert_eq!(
        studio.selected_tracks,
        vec![all[1]],
        "modifier click toggles"
    );
    studio.finish_band_selection(all.clone(), Vec::new(), false);
    assert!(all.iter().all(|id| studio.track_is_selected(*id)));
    let last = *all.last().unwrap();
    studio.finish_track_move(&[last], 0);
    assert_eq!(studio.project.tracks[0].id, last);
}

#[test]
fn zoom_steps_are_bounded_and_reversible() {
    let z = zoom_by(56.0, ZOOM_STEP, ARRANGE_ZOOM);
    assert!((zoom_by(z, 1.0 / ZOOM_STEP, ARRANGE_ZOOM) - 56.0).abs() < 1e-3);
    assert_eq!(zoom_by(300.0, 4.0, ARRANGE_ZOOM), ARRANGE_ZOOM.1);
    assert_eq!(zoom_by(9.0, 0.1, ARRANGE_ZOOM), ARRANGE_ZOOM.0);
    assert_eq!(zoom_by(56.0, f32::NAN, ARRANGE_ZOOM), 56.0);
}

#[test]
fn zoom_keeps_the_beat_under_the_pointer_in_place() {
    // Track headers are 225 px; the view is scrolled 400 px; the pointer
    // is 300 px into the view, over beat (400 + 300 - 225) / 50 = 9.5.
    let (header, scroll, view_x) = (225.0, 400.0, 300.0);
    let new_scroll = zoom_anchor_offset(50.0, 100.0, header, scroll, view_x);
    let beat_after = (new_scroll + view_x - header) / 100.0;
    assert!(
        (beat_after - 9.5).abs() < 1e-4,
        "beat moved to {beat_after}"
    );
    // Zooming out near the start never scrolls before zero.
    assert_eq!(zoom_anchor_offset(100.0, 10.0, header, 0.0, 250.0), 0.0);
    // Anchor at the view's left edge keeps the left beat.
    let left = zoom_anchor_offset(50.0, 80.0, header, 1225.0, 0.0);
    assert!(((left - header) / 80.0 - 20.0).abs() < 1e-4);
}

#[test]
fn keyboard_zoom_targets_the_editor_under_the_pointer() {
    let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
    let mut studio = Studio::new(&creation, None);
    studio.detail_rect = Rect::from_min_max(Pos2::new(0.0, 600.0), Pos2::new(1500.0, 900.0));
    studio.detail = Detail::Clip;
    studio.request_keyboard_zoom(Some(Pos2::new(700.0, 700.0)), true);
    assert_eq!(studio.zoom_request.unwrap().target, ZoomTarget::Detail);
    studio.request_keyboard_zoom(Some(Pos2::new(700.0, 300.0)), false);
    let request = studio.zoom_request.unwrap();
    assert_eq!(request.target, ZoomTarget::Arrangement);
    assert!(request.factor < 1.0);
    studio.request_keyboard_zoom(None, true);
    assert_eq!(
        studio.zoom_request.unwrap().target,
        ZoomTarget::Arrangement,
        "default"
    );
    studio.detail = Detail::Mixer;
    studio.request_keyboard_zoom(Some(Pos2::new(700.0, 700.0)), true);
    assert_eq!(studio.zoom_request.unwrap().target, ZoomTarget::Arrangement);
}

/// Ctrl+scroll over the Arrangement zooms around the pointer and the
/// next frame scrolls so the same beat stays under it.
#[test]
fn ctrl_scroll_zooms_the_arrangement_around_the_pointer() {
    use egui::{Event, Modifiers, MouseWheelUnit, RawInput};
    let ctx = eg_test_context();
    let creation = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut studio = Studio::new(&creation, None);
    let frame = |studio: &mut Studio, events: Vec<Event>, modifiers: Modifiers| {
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 480.0))),
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
            },
        );
    };
    frame(&mut studio, vec![], Modifiers::NONE);
    let pointer = Pos2::new(700.0, 300.0);
    frame(
        &mut studio,
        vec![Event::PointerMoved(pointer)],
        Modifiers::NONE,
    );
    let before = studio.zoom;
    frame(
        &mut studio,
        vec![Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: Vec2::new(0.0, 3.0),
            modifiers: Modifiers::CTRL,
        }],
        Modifiers::CTRL,
    );
    for _ in 0..3 {
        frame(&mut studio, vec![], Modifiers::NONE);
    }
    assert!(
        studio.zoom > before,
        "ctrl+scroll up zooms in: {before} -> {}",
        studio.zoom
    );
    assert!(studio.zoom <= ARRANGE_ZOOM.1);
}
