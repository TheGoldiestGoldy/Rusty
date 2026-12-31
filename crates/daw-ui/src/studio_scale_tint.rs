// SPDX-License-Identifier: GPL-3.0-or-later
// The scale highlight of the piano roll: its colour, how strongly it tints
// the rows of the scale, and the lamps it lights on the keys. The colour is
// an app preference chosen from the five timeline colours, so the palette
// does not grow.

use super::*;

/// Preference file with the colour's name, such as `ember`.
const PREF: &str = "scale-highlight-colour";
const HELP: &str = "colour of the scale highlight in the piano roll: the rows of the scale and the lamps on their keys.";

/// Share of the colour's full strength on the root row. Ember gives exactly
/// `EG_EMBER_LO`, the tint the root row always had.
const ROOT_ROW: f32 = 0.2275;
/// The other rows of the scale: strong enough to read as bands beside the
/// black rows, and still far below the notes drawn on them.
const SCALE_ROW: f32 = 0.13;
/// The dark rail on the right edge of a key that holds its lamp.
const RAIL_W: f32 = 5.0;

/// Where a pitch stands in the clip's scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScaleDegree {
    Root,
    InScale,
    Outside,
}

impl ScaleDegree {
    pub(super) fn of(root: bool, in_scale: bool) -> Self {
        match (root, in_scale) {
            (true, _) => Self::Root,
            (false, true) => Self::InScale,
            (false, false) => Self::Outside,
        }
    }
}

/// `color` at `share` of its strength, levelled so every colour is as bright
/// as ember would be: a mint row must not outshine an ember row.
fn levelled(color: Color32, share: f32) -> Color32 {
    let luma = |c: Color32| {
        0.2126 * f32::from(c.r()) + 0.7152 * f32::from(c.g()) + 0.0722 * f32::from(c.b())
    };
    eg_shade(color, share * luma(EG_EMBER) / luma(color).max(1.0))
}

/// Fill of one piano-roll row. `tint` is the highlight colour, or None while
/// the highlight is off.
pub(super) fn scale_row_fill(tint: Option<Color32>, degree: ScaleDegree, black_key: bool) -> Color32 {
    match (tint, degree) {
        (Some(tint), ScaleDegree::Root) => levelled(tint, ROOT_ROW),
        (Some(tint), ScaleDegree::InScale) => levelled(tint, SCALE_ROW),
        // Black is a material: rows differ by hairlines and a barely lifted
        // carbon for black keys, not grey soup.
        _ if black_key => EG_CARBON,
        _ => EG_VOID,
    }
}

/// The rail on a key and the lamp in it: as tall as the key for the root, a
/// short one for the other notes of the scale, none outside the scale.
pub(super) fn scale_key_lamp(key: Rect, degree: ScaleDegree) -> (Rect, Option<Rect>) {
    let rail = Rect::from_min_max(
        Pos2::new(key.right() - RAIL_W, key.top()),
        key.right_bottom(),
    );
    let height = match degree {
        ScaleDegree::Root => key.height(),
        ScaleDegree::InScale => (key.height() * 0.5).round().clamp(1.0, 5.0),
        ScaleDegree::Outside => return (rail, None),
    };
    // Whole pixels from the key's own edge, so lamps do not shimmer in a
    // scrolled keyboard.
    let top = key.top() + ((key.height() - height) * 0.5).floor();
    let lamp = Rect::from_min_size(
        Pos2::new(rail.left() + 1.0, top),
        Vec2::new(RAIL_W - 2.0, height),
    );
    (rail, Some(lamp))
}

/// Light the key of a row. Every key gets the dark rail, so an unlit key
/// still shows where its lamp is.
pub(super) fn paint_scale_key_lamp(
    painter: &egui::Painter,
    key: Rect,
    degree: ScaleDegree,
    tint: Color32,
) {
    let (rail, lamp) = scale_key_lamp(key, degree);
    painter.rect_filled(rail, 0.0, EG_CHASSIS_INK);
    if let Some(lamp) = lamp {
        painter.rect_filled(lamp, 0.0, tint);
    }
}

/// The saved highlight colour. Ember when nothing valid is saved.
pub(super) fn load_scale_tint(dir: Option<&Path>) -> daw_core::TimelineColor {
    let saved = read_pref(dir, PREF);
    let name = saved.as_deref().map_or("", str::trim);
    daw_core::TimelineColor::ALL
        .into_iter()
        .find(|color| color.label().eq_ignore_ascii_case(name))
        .unwrap_or_default()
}

impl Studio {
    pub(super) fn set_scale_tint(&mut self, color: daw_core::TimelineColor) {
        if color == self.settings.scale_tint {
            return;
        }
        self.settings.scale_tint = color;
        let name = color.label().to_lowercase();
        if let Err(error) = self.settings.save(PREF, &format!("{name}\n")) {
            self.error = Some(format!(
                "could not save the scale highlight colour: {error}"
            ));
        }
    }

    /// The group on the GENERAL page of Settings.
    pub(super) fn settings_scale_tint(&mut self, ui: &mut egui::Ui) {
        eg_group_row(ui, "scale highlight colour", None);
        ui.add_space(4.0);
        let row = ui.horizontal(|ui| {
            for color in daw_core::TimelineColor::ALL {
                let label = color.label().to_uppercase();
                let key = eg_key(
                    ui,
                    ("settings-scale-tint", label.as_str()),
                    Vec2::new(96.0, 28.0),
                    &label,
                    self.settings.scale_tint == color,
                    EgKeyStyle::Toggle,
                )
                .help("SCALE HIGHLIGHT COLOUR", HELP);
                // The colour itself: its name alone says little.
                let chip = Rect::from_center_size(
                    key.rect.left_center() + Vec2::new(11.0, 0.0),
                    Vec2::splat(8.0),
                );
                ui.painter()
                    .rect_filled(chip, 0.0, eg_timeline_color(color));
                if key.clicked() {
                    self.set_scale_tint(color);
                }
            }
        });
        self.settings_anchor(ui, "scale highlight colour", row.response.rect);
    }
}

#[cfg(test)]
#[path = "studio_scale_tint_tests.rs"]
mod scale_tint_tests;
