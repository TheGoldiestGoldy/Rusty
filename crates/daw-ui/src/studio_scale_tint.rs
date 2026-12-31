// SPDX-License-Identifier: GPL-3.0-or-later
// The scale highlight of the piano roll: its colour, how strongly it tints
// the rows of the scale, and the marks it puts on their keys. The colour is
// an app preference. It is never ember: that stays for what is active, which
// is here the row and the key of the root note.

use super::*;

/// Preference file with the colour's name, such as `yellow`.
const PREF: &str = "scale-highlight-colour";
const HELP: &str = "colour of the piano roll's highlight: the rows a scale and its chords use, and the marks on their keys.";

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

/// How bright a row of the scale is, out of 255: a little above the black
/// rows, far below the notes, and the same for every colour.
const SCALE_ROW_LUMA: f32 = 21.0;
/// Space on the right edge of a key for its mark.
pub(super) const SCALE_MARK_W: f32 = 6.0;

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

/// Fill of one piano-roll row. `tint` is the highlight colour, or None while
/// the highlight is off.
pub(super) fn scale_row_fill(
    tint: Option<Color32>,
    degree: ScaleDegree,
    black_key: bool,
) -> Color32 {
    match (tint, degree) {
        (Some(_), ScaleDegree::Root) => EG_EMBER_LO,
        (Some(tint), ScaleDegree::InScale) => {
            let luma = 0.2126 * f32::from(tint.r())
                + 0.7152 * f32::from(tint.g())
                + 0.0722 * f32::from(tint.b());
            eg_shade(tint, SCALE_ROW_LUMA / luma.max(1.0))
        }
        // Black is a material: rows differ by hairlines and a barely lifted
        // carbon for black keys, not grey soup.
        _ if black_key => EG_CARBON,
        _ => EG_VOID,
    }
}

/// The mark on a key: as tall as the key for the root, a small square for the
/// other notes of the scale, none outside the scale.
pub(super) fn scale_key_mark(key: Rect, degree: ScaleDegree) -> Option<Rect> {
    let size = match degree {
        ScaleDegree::Root => Vec2::new(3.0, key.height()),
        ScaleDegree::InScale => Vec2::new(4.0, key.height().min(4.0)),
        ScaleDegree::Outside => return None,
    };
    // Whole pixels from the key's own edge, so marks do not shimmer in a
    // scrolled keyboard.
    let top = key.top() + ((key.height() - size.y) * 0.5).floor();
    Some(Rect::from_min_size(
        Pos2::new(key.right() - 1.0 - size.x, top),
        size,
    ))
}

/// Mark the key of a row: the root in ember, the scale in its own colour.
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
        eg_group_row(ui, "chord highlight", None);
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
                .help("CHORD HIGHLIGHT", HELP);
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
        self.settings_anchor(ui, "chord highlight", row.response.rect);
    }
}

#[cfg(test)]
#[path = "studio_scale_tint_tests.rs"]
mod scale_tint_tests;
