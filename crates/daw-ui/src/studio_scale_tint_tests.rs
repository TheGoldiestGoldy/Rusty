// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn luma(color: Color32) -> f32 {
    0.2126 * f32::from(color.r()) + 0.7152 * f32::from(color.g()) + 0.0722 * f32::from(color.b())
}

#[test]
fn the_scale_tints_its_rows_quietly_and_the_root_row_stays_ember() {
    for color in ScaleTint::ALL {
        let tint = Some(color.color());
        assert_eq!(scale_row_fill(tint, ScaleDegree::Root, false), EG_EMBER_LO);
        let row = scale_row_fill(tint, ScaleDegree::InScale, false);
        // Before, the rows were rgb(17, 13, 11): hardly lifted off black.
        assert!(luma(row) > luma(Color32::from_rgb(17, 13, 11)) + 4.0);
        assert!(luma(row) < luma(EG_EMBER_LO), "{color:?}: {row:?}");
        assert_eq!(
            scale_row_fill(tint, ScaleDegree::InScale, true),
            row,
            "a black key in the scale gets the same row"
        );
        assert_eq!(scale_row_fill(tint, ScaleDegree::Outside, false), EG_VOID);
        assert_eq!(scale_row_fill(tint, ScaleDegree::Outside, true), EG_CARBON);
        // Ember has three times as much red as green. No row comes near it.
        assert!(row.r() < row.g().saturating_mul(2), "{color:?}: {row:?}");
    }
    assert_eq!(scale_row_fill(None, ScaleDegree::Root, false), EG_VOID);
    assert_eq!(scale_row_fill(None, ScaleDegree::InScale, true), EG_CARBON);
}

#[test]
fn a_key_of_the_scale_carries_a_small_mark_and_the_root_a_tall_one() {
    // Rows of 12, 18 and 48 px, less their hairline.
    for height in [11.0, 17.0, 47.0] {
        let key = Rect::from_min_size(Pos2::new(0.0, 40.5), Vec2::new(PIANO_KEY_W - 1.0, height));
        assert!(scale_key_mark(key, ScaleDegree::Outside).is_none());
        let root = scale_key_mark(key, ScaleDegree::Root).unwrap();
        let note = scale_key_mark(key, ScaleDegree::InScale).unwrap();
        for mark in [root, note] {
            assert!(key.contains_rect(mark), "{height}: {mark:?} in {key:?}");
            assert!(
                key.right() - mark.left() <= SCALE_MARK_W,
                "the note name starts left of the marks"
            );
        }
        assert_eq!(root.height(), key.height());
        assert!(note.height() * 2.0 <= root.height());
        assert!((note.center().y - key.center().y).abs() <= 0.5);
    }
}

#[test]
fn the_colour_is_saved_and_anything_else_falls_back_to_yellow() {
    let dir = std::env::temp_dir().join(format!("rustie-scale-tint-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut studio = Studio::with_sample_rate(48_000);
    studio.settings.config_dir = Some(dir.clone());
    assert_eq!(load_scale_tint(Some(&dir)), ScaleTint::Yellow);
    assert_eq!(studio.settings.scale_tint, ScaleTint::Yellow);

    studio.set_scale_tint(ScaleTint::Teal);
    let file = dir.join("scale-highlight-colour");
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), "teal");
    assert_eq!(
        AppSettings::load(Some(dir.clone())).scale_tint,
        ScaleTint::Teal
    );

    // The five colours it had before are among the names that mean nothing.
    for (saved, expected) in [
        ("", ScaleTint::Yellow),
        ("purple\n", ScaleTint::Yellow),
        ("\u{0}\u{1}../../etc", ScaleTint::Yellow),
        ("ember", ScaleTint::Yellow),
        ("amber", ScaleTint::Yellow),
        ("sky", ScaleTint::Yellow),
        ("mint", ScaleTint::Yellow),
        ("rose", ScaleTint::Yellow),
        ("  BLUE \n", ScaleTint::Blue),
    ] {
        std::fs::write(&file, saved).unwrap();
        assert_eq!(load_scale_tint(Some(&dir)), expected, "{saved:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every rectangle the piano roll fills with exactly `color`.
fn filled(studio: &mut Studio, color: Color32) -> Vec<Rect> {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let clip = studio
        .project
        .tracks
        .iter()
        .flat_map(|track| track.all_clips())
        .find(|clip| matches!(clip.kind, ClipKind::Midi(_)))
        .cloned()
        .expect("the starter project has a MIDI clip");
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 700.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.piano_editor(ui, &clip));
        },
    );
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Rect(rect) if rect.fill == color => Some(rect.rect),
            _ => None,
        })
        .collect()
}

#[test]
fn the_piano_roll_tints_the_scale_and_marks_its_keys_in_the_chosen_colour() {
    let mut studio = Studio::with_sample_rate(44_100);
    studio.scale_highlight = true;
    studio.settings.scale_tint = ScaleTint::Teal;
    let teal = ScaleTint::Teal.color();

    let marks = filled(&mut studio, teal);
    assert!(marks.len() >= 6, "a mark for each visible key of the scale");
    let edge = marks[0].right();
    assert!(
        marks
            .iter()
            .all(|mark| (mark.right() - edge).abs() < 0.01 && mark.width() <= 4.0),
        "small marks on the edge of the keys: {marks:?}"
    );
    assert!(edge < PIANO_KEY_W + 40.0, "{edge}");
    let roots = |studio: &mut Studio| {
        let marks = filled(studio, EG_EMBER);
        marks
            .into_iter()
            .filter(|mark| (mark.right() - edge).abs() < 0.01)
            .count()
    };
    assert!(roots(&mut studio) >= 1, "the root keeps its ember mark");

    let row = scale_row_fill(Some(teal), ScaleDegree::InScale, false);
    let rows = filled(&mut studio, row);
    assert!(
        rows.len() >= 6 && rows.iter().all(|row| row.width() > 400.0),
        "the rows of the scale carry the same colour, dimmed: {rows:?}"
    );

    studio.scale_highlight = false;
    assert!(filled(&mut studio, teal).is_empty(), "off means no marks");
    assert_eq!(roots(&mut studio), 0);
}
