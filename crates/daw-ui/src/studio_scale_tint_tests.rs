// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn luma(color: Color32) -> f32 {
    0.2126 * f32::from(color.r()) + 0.7152 * f32::from(color.g()) + 0.0722 * f32::from(color.b())
}

/// The values the owner chose, with blue and teal as bright as yellow.
#[test]
fn the_scale_fills_its_rows_and_the_root_row_stays_ember() {
    let yellow = scale_row_fill(Some(ScaleTint::Yellow.color()), ScaleDegree::InScale, false);
    assert_eq!(yellow, Color32::from_rgb(48, 37, 9));
    for color in ScaleTint::ALL {
        let tint = Some(color.color());
        assert_eq!(scale_row_fill(tint, ScaleDegree::Root, false), EG_EMBER_LO);
        let row = scale_row_fill(tint, ScaleDegree::InScale, false);
        assert!((luma(row) - luma(yellow)).abs() < 1.0, "{color:?}: {row:?}");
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

/// One physical pixel at the top and bottom of a row, on whole pixels at any
/// scroll and scaling, and one line between two rows of the scale, not two.
#[test]
fn a_row_of_the_scale_has_thin_crisp_lines_and_shares_them_with_its_neighbour() {
    let lines = |scaling: f32, top: f32, height: f32, degrees: &[ScaleDegree]| {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            viewports: std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    native_pixels_per_point: Some(scaling),
                    ..Default::default()
                },
            ))
            .collect(),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            let mut above = ScaleDegree::Outside;
            for (index, &degree) in degrees.iter().enumerate() {
                let row = Rect::from_min_size(
                    Pos2::new(62.0, top + index as f32 * height),
                    Vec2::new(600.0, height),
                );
                let tint = ScaleTint::Yellow.color();
                paint_scale_row_lines(&painter, row, degree, above, tint);
                above = degree;
            }
        });
        let lines = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Rect(line) => Some((line.rect, line.fill)),
            _ => None,
        });
        lines.collect::<Vec<_>>()
    };
    use ScaleDegree::{InScale, Outside, Root};
    let yellow = Color32::from_rgb(133, 102, 24);
    let ember = Color32::from_rgb(153, 54, 19);
    let colors = |degrees: &[ScaleDegree]| -> Vec<Color32> {
        let lines = lines(1.0, 100.0, 18.0, degrees);
        lines.into_iter().map(|(_, color)| color).collect()
    };
    assert_eq!(colors(&[Outside, InScale, Outside]), [yellow, yellow]);
    assert_eq!(colors(&[Outside, Root, Outside]), [ember, ember]);
    assert_eq!(
        colors(&[InScale, InScale]),
        [yellow, yellow, yellow],
        "one between them"
    );
    assert_eq!(colors(&[InScale, Root]), [yellow, yellow, ember]);
    for scaling in [1.0, 1.25, 1.5, 2.0] {
        for (top, height) in [(100.0, 18.0), (99.37, 18.0), (100.2, 12.6)] {
            for (line, _) in lines(scaling, top, height, &[InScale]) {
                for edge in [line.top(), line.bottom()] {
                    let pixel = edge * scaling;
                    assert!((pixel - pixel.round()).abs() < 0.01, "{scaling}: {line:?}");
                }
                assert!((line.height() * scaling - 1.0).abs() < 0.01);
                assert!(line.top() > top - 0.6 && line.bottom() <= top + height);
            }
        }
    }
}

/// Yellow on a white key is hard to see, so each mark sits in a dark socket.
#[test]
fn a_key_of_the_scale_carries_a_lamp_in_a_dark_socket_and_the_root_a_tall_bar() {
    // Rows of 12, 18 and 48 px, less their hairline.
    for height in [11.0, 17.0, 47.0] {
        let key = Rect::from_min_size(Pos2::new(0.0, 40.5), Vec2::new(PIANO_KEY_W - 1.0, height));
        assert!(scale_key_mark(key, ScaleDegree::Outside).is_none());
        let root = scale_key_mark(key, ScaleDegree::Root).unwrap();
        let note = scale_key_mark(key, ScaleDegree::InScale).unwrap();
        for mark in [root, note.expand(1.0)] {
            assert!(key.contains_rect(mark), "{height}: {mark:?} in {key:?}");
            assert!(
                key.right() - mark.left() <= SCALE_MARK_W,
                "the note name starts left of the marks"
            );
        }
        assert_eq!(root.height(), key.height());
        assert!(note.width() == note.height() && (6.0..=7.0).contains(&note.width()));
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

    // The first frame scrolls to the notes.
    filled(&mut studio, teal);
    let marks = filled(&mut studio, teal);
    assert!(marks.len() >= 6, "a mark for each visible key of the scale");
    let edge = marks[0].right();
    assert!(
        marks
            .iter()
            .all(|mark| (mark.right() - edge).abs() < 0.01 && mark.width() <= 7.0),
        "small marks on the edge of the keys: {marks:?}"
    );
    assert!(edge < PIANO_KEY_W + 40.0, "{edge}");
    let sockets = filled(&mut studio, EG_CHASSIS_INK);
    assert!(
        marks.iter().all(|mark| {
            let mut sockets = sockets.iter();
            sockets.any(|socket| {
                (socket.width() - mark.width() - 2.0).abs() < 0.01
                    && (socket.center() - mark.center()).length() < 0.01
            })
        }),
        "a dark socket around each: {sockets:?}"
    );
    let roots = |studio: &mut Studio| {
        let marks = filled(studio, EG_EMBER);
        marks
            .into_iter()
            .filter(|mark| (mark.right() - edge).abs() < 2.01 && mark.width() == 3.0)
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
