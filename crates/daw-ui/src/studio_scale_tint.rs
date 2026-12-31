// SPDX-License-Identifier: GPL-3.0-or-later
// The scale highlight of the piano roll: its colour, how strongly it tints
// the rows of the scale, and the marks it puts on their keys. The colour is
// an app preference. It is never ember: that stays for what is active, which
// is here the row and the key of the root note.

use super::*;

/// Preference file with the colour's name, such as `yellow`.
const PREF: &str = "scale-highlight-colour";
const HELP: &str = "colour of the piano roll's highlight: the rows a scale and its chords use, and the lamps on their keys.";

/// The colours the owner chose for the highlight, yellow first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ScaleTint {
    #[default]
    Yellow,
    Blue,
    Teal,
}

impl ScaleTint {
    const ALL: [Self; 3] = [Self::Yellow, Self::Blue, Self::Teal];

    const fn name(self) -> &'static str {
        match self {
            Self::Yellow => "yellow",
            Self::Blue => "blue",
            Self::Teal => "teal",
        }
    }

    pub(super) const fn color(self) -> Color32 {
        match self {
            Self::Yellow => Color32::from_rgb(255, 196, 46),
            Self::Blue => Color32::from_rgb(84, 160, 255),
            Self::Teal => Color32::from_rgb(38, 198, 186),
        }
    }
}

/// How strongly the rows of the scale are filled, and the thin lines at their
/// top and bottom, as a share of the full yellow. The other colours come out
/// as bright as yellow does. Lines as strong as the fill are no lines.
const SCALE_FILL: f32 = 0.19;
const SCALE_LINE: f32 = 0.52;
/// The lines of the root row, as a share of ember.
const ROOT_LINE: f32 = 0.6;
/// Space on the right edge of a key for its mark.
pub(super) const SCALE_MARK_W: f32 = 9.0;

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

fn share_of(color: Color32, share: f32) -> Color32 {
    let part = |channel: u8| (f32::from(channel) * share).round() as u8;
    Color32::from_rgb(part(color.r()), part(color.g()), part(color.b()))
}

/// `share` of `tint`, made as bright as the same share of yellow is.
fn as_bright_as_yellow(tint: Color32, share: f32) -> Color32 {
    let luma = |color: Color32| {
        0.2126 * f32::from(color.r())
            + 0.7152 * f32::from(color.g())
            + 0.0722 * f32::from(color.b())
    };
    share_of(tint, share * luma(ScaleTint::Yellow.color()) / luma(tint))
}

/// Draw the thin lines of a row of the scale, one physical pixel each, inside
/// `row`, whose last point is the hairline between rows. The line between two
/// rows of the scale belongs to the upper one.
pub(super) fn paint_scale_row_lines(
    painter: &egui::Painter,
    row: Rect,
    degree: ScaleDegree,
    above: ScaleDegree,
    tint: Color32,
) {
    let color = match degree {
        ScaleDegree::Root => share_of(EG_EMBER, ROOT_LINE),
        ScaleDegree::InScale => as_bright_as_yellow(tint, SCALE_LINE),
        ScaleDegree::Outside => return,
    };
    let scale = painter.pixels_per_point();
    let line = |pixel: f32| {
        let top = pixel / scale;
        Rect::from_min_max(
            Pos2::new(row.left(), top),
            Pos2::new(row.right(), top + 1.0 / scale),
        )
    };
    if above == ScaleDegree::Outside {
        painter.rect_filled(line((row.top() * scale).round()), 0.0, color);
    }
    let hairline = ((row.bottom() - 1.0) * scale).round();
    painter.rect_filled(line(hairline - 1.0), 0.0, color);
}

/// Fill of one piano-roll row. `tint` is the highlight colour, or None while
/// the highlight is off.
pub(super) fn scale_row_fill(
    tint: Option<Color32>,
    degree: ScaleDegree,
    black_key: bool,
) -> Color32 {
    match (tint, degree) {
        (Some(_), ScaleDegree::Root) => EG_EMBER_LO,
        (Some(tint), ScaleDegree::InScale) => as_bright_as_yellow(tint, SCALE_FILL),
        // Black is a material: rows differ by hairlines and a barely lifted
        // carbon for black keys, not grey soup.
        _ if black_key => EG_CARBON,
        _ => EG_VOID,
    }
}

/// The mark on a key: a bar as tall as the key for the root, a small lamp for
/// the other notes of the scale, none outside the scale.
pub(super) fn scale_key_mark(key: Rect, degree: ScaleDegree) -> Option<Rect> {
    let size = match degree {
        ScaleDegree::Root => Vec2::new(3.0, key.height()),
        ScaleDegree::InScale => Vec2::splat(6.0),
        ScaleDegree::Outside => return None,
    };
    // Whole pixels from the key's own edge, so marks do not shimmer in a
    // scrolled keyboard.
    let top = key.top() + ((key.height() - size.y) * 0.5).floor();
    // One more pixel for the socket around a lamp.
    let right = if degree == ScaleDegree::Root {
        key.right() - 1.0
    } else {
        key.right() - 2.0
    };
    Some(Rect::from_min_size(Pos2::new(right - size.x, top), size))
}

/// Mark the key of a row: the root in ember, the scale in its own colour. A
/// dark socket sets a lamp off from the key, which is white like yellow is.
pub(super) fn paint_scale_key_mark(
    painter: &egui::Painter,
    key: Rect,
    degree: ScaleDegree,
    tint: Color32,
) {
    if let Some(mark) = scale_key_mark(key, degree) {
        let color = if degree == ScaleDegree::Root {
            EG_EMBER
        } else {
            painter.rect_filled(mark.expand(1.0), 0.0, EG_CHASSIS_INK);
            tint
        };
        painter.rect_filled(mark, 0.0, color);
    }
}

/// The saved highlight colour, or yellow when nothing valid is saved.
pub(super) fn load_scale_tint(dir: Option<&Path>) -> ScaleTint {
    let saved = read_pref(dir, PREF);
    let name = saved.as_deref().map_or("", str::trim);
    ScaleTint::ALL
        .into_iter()
        .find(|color| color.name().eq_ignore_ascii_case(name))
        .unwrap_or_default()
}

impl Studio {
    pub(super) fn set_scale_tint(&mut self, color: ScaleTint) {
        if color == self.settings.scale_tint {
            return;
        }
        self.settings.scale_tint = color;
        let name = color.name();
        if let Err(error) = self.settings.save(PREF, &format!("{name}\n")) {
            self.error = Some(format!("could not save the highlight colour: {error}"));
        }
    }

    /// The group on the GENERAL page of Settings.
    pub(super) fn settings_scale_tint(&mut self, ui: &mut egui::Ui) {
        eg_group_row(ui, "scale highlight", None);
        ui.add_space(4.0);
        let row = ui.horizontal(|ui| {
            for color in ScaleTint::ALL {
                let label = color.name().to_uppercase();
                let key = eg_key(
                    ui,
                    ("settings-scale-tint", label.as_str()),
                    Vec2::new(96.0, 28.0),
                    &label,
                    self.settings.scale_tint == color,
                    EgKeyStyle::Toggle,
                )
                .help("SCALE HIGHLIGHT", HELP);
                // The colour itself: its name alone says little.
                let chip = Rect::from_center_size(
                    key.rect.left_center() + Vec2::new(11.0, 0.0),
                    Vec2::splat(8.0),
                );
                ui.painter().rect_filled(chip, 0.0, color.color());
                if key.clicked() {
                    self.set_scale_tint(color);
                }
            }
        });
        self.settings_anchor(ui, "scale highlight", row.response.rect);
    }
}

#[cfg(test)]
#[path = "studio_scale_tint_tests.rs"]
mod scale_tint_tests;
