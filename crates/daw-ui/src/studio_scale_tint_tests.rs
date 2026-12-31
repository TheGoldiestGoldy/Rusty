// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use daw_core::TimelineColor;

fn luma(color: Color32) -> f32 {
    0.2126 * f32::from(color.r()) + 0.7152 * f32::from(color.g()) + 0.0722 * f32::from(color.b())
}

#[test]
fn ember_keeps_its_root_row_and_the_other_rows_of_the_scale_read_as_bands() {
    let ember = Some(EG_EMBER);
    assert_eq!(scale_row_fill(ember, ScaleDegree::Root, false), EG_EMBER_LO);
    let band = scale_row_fill(ember, ScaleDegree::InScale, false);
    // The tint was rgb(17, 13, 11): hardly lifted off the black rows.
    assert!(band.r() >= 30 && band.r() > band.g() * 2, "{band:?}");
    assert!(luma(band) > luma(EG_CARBON) + 4.0, "{band:?}");
    assert!(
        luma(band) < luma(EG_EMBER_LO) - 4.0,
        "the root row stays the strongest: {band:?}"
    );
    assert_eq!(
        scale_row_fill(ember, ScaleDegree::InScale, true),
        band,
        "a black key in the scale gets the same band"
    );
    // Outside the scale, and with the highlight off, rows are plain.
    for tint in [ember, None] {
        assert_eq!(scale_row_fill(tint, ScaleDegree::Outside, false), EG_VOID);
        assert_eq!(scale_row_fill(tint, ScaleDegree::Outside, true), EG_CARBON);
    }
    assert_eq!(scale_row_fill(None, ScaleDegree::Root, false), EG_VOID);
    assert_eq!(scale_row_fill(None, ScaleDegree::InScale, true), EG_CARBON);
}

#[test]
fn every_colour_tints_the_rows_as_strongly_as_ember_and_keeps_its_hue() {
    let ember = Some(EG_EMBER);
    for color in TimelineColor::ALL {
        let full = eg_timeline_color(color);
        for degree in [ScaleDegree::Root, ScaleDegree::InScale] {
            let row = scale_row_fill(Some(full), degree, false);
            let reference = scale_row_fill(ember, degree, false);
            assert!(
                (luma(row) - luma(reference)).abs() < 2.0,
                "{color:?} {degree:?}: {row:?} against {reference:?}"
            );
            let channels = |c: Color32| [c.r(), c.g(), c.b()];
            let strongest = |c: Color32| {
                let channels = channels(c);
                (0..3).max_by_key(|index| channels[*index]).unwrap()
            };
            assert_eq!(strongest(row), strongest(full), "{color:?} {degree:?}");
        }
    }
}

#[test]
fn a_key_of_the_scale_carries_a_lamp_and_the_root_a_longer_one() {
    // Rows of 12, 18 and 48 px, less their hairline.
    for height in [11.0, 17.0, 47.0] {
        let key = Rect::from_min_size(Pos2::new(0.0, 40.5), Vec2::new(PIANO_KEY_W - 1.0, height));
        let (rail, root) = scale_key_lamp(key, ScaleDegree::Root);
        let (_, note) = scale_key_lamp(key, ScaleDegree::InScale);
        let (unlit, none) = scale_key_lamp(key, ScaleDegree::Outside);
        let (root, note) = (root.unwrap(), note.unwrap());
        assert!(none.is_none(), "a key outside the scale stays unlit");
        assert_eq!(unlit, rail, "and still shows where its lamp is");
        assert_eq!(
            (rail.right(), rail.top(), rail.bottom()),
            (key.right(), key.top(), key.bottom())
        );
        assert!(
            rail.width() <= 8.0,
            "a note name still fits between the rail and the black keys"
        );
        for lamp in [root, note] {
            assert!(rail.contains_rect(lamp), "{height}: {lamp:?} in {rail:?}");
            assert!(lamp.width() >= 3.0);
        }
        assert_eq!(root.height(), key.height());
        assert!(
            note.height() >= 3.0 && note.height() * 2.0 <= root.height(),
            "{height}: {}",
            note.height()
        );
        assert!((note.center().y - key.center().y).abs() <= 0.5);
    }
}

#[test]
fn the_colour_is_saved_and_a_damaged_file_falls_back_to_ember() {
    let dir = std::env::temp_dir().join(format!("rustie-scale-tint-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut studio = Studio::with_sample_rate(48_000);
    studio.settings.config_dir = Some(dir.clone());
    assert_eq!(load_scale_tint(Some(&dir)), TimelineColor::Ember);
    assert_eq!(studio.settings.scale_tint, TimelineColor::Ember);

    studio.set_scale_tint(TimelineColor::Mint);
    let file = dir.join("scale-highlight-colour");
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), "mint");
    assert_eq!(
        AppSettings::load(Some(dir.clone())).scale_tint,
        TimelineColor::Mint
    );

    for (saved, expected) in [
        ("", TimelineColor::Ember),
        ("purple\n", TimelineColor::Ember),
        ("\u{0}\u{1}../../etc", TimelineColor::Ember),
        ("  SKY \n", TimelineColor::Sky),
        ("rose", TimelineColor::Rose),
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
fn the_piano_roll_tints_the_scale_and_lights_its_keys_in_the_chosen_colour() {
    let mut studio = Studio::with_sample_rate(44_100);
    studio.scale_highlight = true;
    // A colour nothing else in the piano roll uses.
    studio.settings.scale_tint = TimelineColor::Mint;
    let mint = eg_timeline_color(TimelineColor::Mint);

    let lamps = filled(&mut studio, mint);
    assert!(lamps.len() >= 7, "a lamp for each visible key of the scale");
    let keys_end = lamps[0].right();
    assert!(
        lamps.iter().all(|lamp| {
            (lamp.width() - (SCALE_RAIL_W - 2.0)).abs() < 0.01
                && (lamp.right() - keys_end).abs() < 0.01
        }),
        "every lamp sits in the rail on the keys: {lamps:?}"
    );
    assert!(keys_end < PIANO_KEY_W + 40.0, "{keys_end}");
    let tallest = lamps.iter().map(|lamp| lamp.height()).fold(0.0, f32::max);
    assert!(
        lamps.iter().any(|lamp| lamp.height() < tallest),
        "the root's lamp is longer than the others"
    );

    let bands = filled(
        &mut studio,
        scale_row_fill(Some(mint), ScaleDegree::InScale, false),
    );
    assert!(
        bands.len() >= 6 && bands.iter().all(|band| band.width() > 400.0),
        "the rows of the scale carry the same colour, dimmed: {bands:?}"
    );

    studio.scale_highlight = false;
    assert!(filled(&mut studio, mint).is_empty(), "off means no lamps");
}
