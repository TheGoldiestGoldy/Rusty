// SPDX-License-Identifier: GPL-3.0-or-later
// Rusty: Ember/Grid theme (2026-11-29). Legacy names map onto the Ember/Grid
// tokens in ember_grid.rs so every existing view picks up the new palette.
// Pure OLED black panels, one orange that means "alive", square keys.

use super::*;

pub(super) const INK_0: Color32 = EG_VOID;
const INK_1: Color32 = EG_CARBON;
pub(super) const STUDIO_BORDER: Color32 = EG_LINE2;
const STUDIO_TEXT: Color32 = EG_BONE;
pub(super) const STUDIO_DIM: Color32 = EG_ASH;
const ACCENT: Color32 = EG_EMBER;
pub(super) const ACCENT_BRIGHT: Color32 = EG_EMBER_HI;
const ACCENT_DARK: Color32 = Color32::from_rgb(90, 34, 14);
pub(super) const ACCENT_TINT: Color32 = EG_EMBER_LO;

pub(super) fn install_midnight_ember_theme(ctx: &egui::Context) {
    install_ember_grid_fonts(ctx);
    let mut visuals = egui::Visuals::dark();
    // Owner, 11 Dec 2026: gray grounds read muddy; panels and windows sit on
    // black and their borders carry the structure instead.
    visuals.panel_fill = INK_0;
    visuals.window_fill = INK_0;
    visuals.extreme_bg_color = INK_0;
    visuals.faint_bg_color = INK_1;
    // Owner, 13 Dec 2026: all-orange text was hard to read. Information is
    // bone; text that can be pressed is lamp red, bold and boxed; orange is
    // left for what is lit, playing or selected.
    visuals.override_text_color = None;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, STUDIO_TEXT);
    visuals.selection.bg_fill = ACCENT_DARK;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_BRIGHT);
    visuals.hyperlink_color = EG_COBALT;
    // Owner, 28 Dec 2026: nothing moves by itself while Rusty is idle. The
    // cursor in a text field stays lit instead of blinking.
    visuals.text_cursor.blink = false;
    // Owner, 13 Dec 2026: black keys with slightly stronger edges, orange for
    // live, cobalt under the pointer. `bg_fill` of the inactive state is the
    // slider and checkbox rail, so it stays a visible line colour; buttons and
    // combo boxes read `weak_bg_fill`, which is black.
    visuals.widgets.noninteractive.bg_fill = INK_0;
    visuals.widgets.noninteractive.weak_bg_fill = INK_0;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, STUDIO_BORDER);
    visuals.widgets.inactive.bg_fill = EG_LINE;
    visuals.widgets.inactive.weak_bg_fill = INK_1;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, STUDIO_BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, EG_LAMP);
    visuals.widgets.hovered.bg_fill = EG_LINE2;
    visuals.widgets.hovered.weak_bg_fill = EG_COBALT_LO;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, EG_COBALT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, EG_BONE);
    visuals.widgets.active.bg_fill = ACCENT_DARK;
    visuals.widgets.active.weak_bg_fill = ACCENT_DARK;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, EG_BONE);
    // Window title bars and open combo boxes: black, not egui's mid gray.
    visuals.widgets.open.weak_bg_fill = INK_1;
    visuals.widgets.open.bg_fill = INK_1;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, EG_COBALT);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, EG_BONE);
    ctx.set_visuals(visuals);
    ctx.style_mut(|style| {
        // 8 px grid; keys, not pills.
        style.spacing.item_spacing = Vec2::new(EG_GRID * 0.75, EG_GRID * 0.75);
        style.spacing.button_padding = Vec2::new(10.0, 6.0);
        style.spacing.interact_size.y = 24.0;
        for widgets in [
            &mut style.visuals.widgets.inactive,
            &mut style.visuals.widgets.hovered,
            &mut style.visuals.widgets.active,
            &mut style.visuals.widgets.noninteractive,
            &mut style.visuals.widgets.open,
        ] {
            // Same radius as `eg_key`: every key in the chrome is one shape.
            widgets.corner_radius = egui::CornerRadius::same(EG_KEY_RADIUS);
        }
        style.visuals.window_corner_radius = egui::CornerRadius::same(6);
        style.visuals.menu_corner_radius = egui::CornerRadius::same(4);
        style.visuals.window_stroke = Stroke::new(1.0_f32, EG_SMOKE);
        style.visuals.window_shadow = egui::Shadow::NONE;
        style.visuals.popup_shadow = egui::Shadow::NONE;
        style.visuals.selection.bg_fill = EG_EMBER_LO;
        style.visuals.selection.stroke = Stroke::new(1.0_f32, EG_EMBER);
        style.visuals.slider_trailing_fill = true;
        style.visuals.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.6 };
        use egui::{FontFamily, TextStyle};
        style.text_styles = [
            (
                TextStyle::Heading,
                FontId::new(17.0, FontFamily::Name(EG_FONT_DISPLAY.into())),
            ),
            (TextStyle::Body, FontId::new(13.0, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(12.5, FontFamily::Name(EG_FONT_LABEL.into())),
            ),
            (TextStyle::Small, FontId::new(10.0, FontFamily::Monospace)),
            (
                TextStyle::Monospace,
                FontId::new(12.0, FontFamily::Monospace),
            ),
        ]
        .into();
    });
}
