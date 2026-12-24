// SPDX-License-Identifier: GPL-3.0-or-later
// UX19-01: contiguous COUNT/AUTO/PUNCH/CLICK (and Session Loop) transport block.
// Included by studio_views.rs so it shares Studio's Ember/Grid painters and tokens.

use super::*;

/// Shared height of each of the two key rows. Two rows make the 40 px group,
/// matching the transport keys beside it.
const TRANSPORT_KEY_ROW_H: f32 = 20.0;
/// Minimum visual padding on each side of a transport legend inside its key.
const TRANSPORT_KEY_PAD_X: f32 = 11.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TransportKeyId {
    Count,
    Auto,
    Punch,
    Click,
    Loop,
}

impl TransportKeyId {
    pub(super) fn slug(self) -> &'static str {
        match self {
            Self::Count => "count",
            Self::Auto => "auto",
            Self::Punch => "punch",
            Self::Click => "click",
            Self::Loop => "loop",
        }
    }
}

/// Column edges and row height are computed once here, then reused for both
/// painting and hit regions. Arrangement shares its two column edges between
/// the upper and lower rows; Session has three upper cells and distributes the
/// two lower keys across the same outer width.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TransportBlockPlan {
    pub(super) width: f32,
    pub(super) row_height: f32,
    top_widths: [f32; 3],
    bottom_widths: [f32; 2],
    has_loop: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct TransportBlockLayout {
    pub(super) outer: Rect,
    pub(super) row_height: f32,
    pub(super) count: Rect,
    pub(super) auto: Rect,
    pub(super) punch: Rect,
    pub(super) click: Rect,
    pub(super) loop_key: Option<Rect>,
}

impl TransportBlockLayout {
    pub(super) fn rect(&self, id: TransportKeyId) -> Rect {
        match id {
            TransportKeyId::Count => self.count,
            TransportKeyId::Auto => self.auto,
            TransportKeyId::Punch => self.punch,
            TransportKeyId::Click => self.click,
            TransportKeyId::Loop => self.loop_key.unwrap_or(Rect::NOTHING),
        }
    }

    #[cfg(test)]
    pub(super) fn cells(&self) -> Vec<(TransportKeyId, Rect)> {
        let mut cells = vec![
            (TransportKeyId::Count, self.count),
            (TransportKeyId::Auto, self.auto),
            (TransportKeyId::Punch, self.punch),
            (TransportKeyId::Click, self.click),
        ];
        if let Some(loop_key) = self.loop_key {
            cells.push((TransportKeyId::Loop, loop_key));
        }
        cells
    }

    pub(super) fn top_row(&self) -> Rect {
        Rect::from_min_max(
            self.outer.min,
            Pos2::new(self.outer.right(), self.outer.top() + self.row_height),
        )
    }

    pub(super) fn bottom_row(&self) -> Rect {
        Rect::from_min_max(
            Pos2::new(self.outer.left(), self.outer.top() + self.row_height),
            self.outer.max,
        )
    }
}

impl TransportBlockPlan {
    pub(super) fn height(&self) -> f32 {
        self.row_height * 2.0
    }

    pub(super) fn size(&self) -> Vec2 {
        Vec2::new(self.width, self.height())
    }

    pub(super) fn layout(&self, outer: Rect) -> TransportBlockLayout {
        let top = outer.top();
        let mid = top + self.row_height;
        let bottom = outer.bottom();
        let has_two_top = !self.has_loop;
        let top_slice = if has_two_top {
            &self.top_widths[..2]
        } else {
            &self.top_widths[..3]
        };
        let top_edges = transport_column_edges(outer.left(), outer.right(), top_slice);
        // Arrangement shares exactly the same two column edges on both rows.
        let bottom_edges = if has_two_top {
            top_edges.clone()
        } else {
            transport_column_edges(outer.left(), outer.right(), &self.bottom_widths)
        };
        let cell = |left: f32, right: f32, top: f32, bottom: f32| {
            Rect::from_min_max(Pos2::new(left, top), Pos2::new(right, bottom))
        };
        let count = cell(top_edges[0], top_edges[1], top, mid);
        let auto;
        let loop_key;
        if has_two_top {
            auto = cell(top_edges[1], top_edges[2], top, mid);
            loop_key = None;
            // The lower row shares the upper row's column edges.
        } else {
            auto = cell(top_edges[1], top_edges[2], top, mid);
            loop_key = Some(cell(top_edges[2], top_edges[3], top, mid));
        }
        let punch = cell(bottom_edges[0], bottom_edges[1], mid, bottom);
        let click = cell(bottom_edges[1], bottom_edges[2], mid, bottom);
        TransportBlockLayout {
            outer,
            row_height: self.row_height,
            count,
            auto,
            punch,
            click,
            loop_key,
        }
    }
}

fn transport_column_edges(left: f32, right: f32, widths: &[f32]) -> Vec<f32> {
    let mut edges = Vec::with_capacity(widths.len() + 1);
    edges.push(left);
    let mut x = left;
    for (index, width) in widths.iter().enumerate() {
        if index + 1 == widths.len() {
            edges.push(right);
        } else {
            x += *width;
            edges.push(x);
        }
    }
    edges
}

fn transport_legend_width(ui: &egui::Ui, label: &str) -> f32 {
    let font = eg_key_legend_font(
        label,
        Vec2::new(TRANSPORT_KEY_ROW_H * 4.0, TRANSPORT_KEY_ROW_H),
    );
    ui.painter()
        .layout_no_wrap(label.to_owned(), font, EG_BONE)
        .size()
        .x
        .ceil()
}

fn transport_min_key_width(ui: &egui::Ui, label: &str) -> f32 {
    transport_legend_width(ui, label) + 2.0 * TRANSPORT_KEY_PAD_X
}

pub(super) fn plan_transport_block(
    ui: &egui::Ui,
    metrics: &TopBarMetrics,
    view: View,
) -> TransportBlockPlan {
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(egui::Id::new("ux19_01_transport_metrics"), *metrics);
    });
    let row_height = TRANSPORT_KEY_ROW_H;
    // Always fit the longest supported count legend, not only the current state.
    let count_min = transport_min_key_width(ui, "COUNT 4").max(metrics.count_key);
    let auto_min = transport_min_key_width(ui, "AUTO");
    let punch_min = transport_min_key_width(ui, "PUNCH");
    let click_min = transport_min_key_width(ui, "CLICK");
    let loop_min = transport_min_key_width(ui, "⟲");
    match view {
        View::Arrangement => {
            let first = count_min.max(punch_min);
            let second = auto_min.max(click_min);
            // Keep the pre-existing Arrangement outer footprint (the OLED
            // boundary and neighbours depend on it), growing only for padding.
            let legacy = metrics.count_key + metrics.spacing + metrics.click_key;
            let width = legacy.max(first + second);
            let extra = width - (first + second);
            // The second column absorbs spare width so COUNT keeps its edge.
            let columns = [first, second + extra];
            TransportBlockPlan {
                width,
                row_height,
                top_widths: [columns[0], columns[1], 0.0],
                bottom_widths: columns,
                has_loop: false,
            }
        }
        View::Session => {
            let natural_top = count_min + auto_min + loop_min;
            let bottom_natural = punch_min + click_min;
            let legacy = metrics.count_key
                + metrics.spacing
                + metrics.automation_key
                + metrics.spacing
                + metrics.click_key;
            let width = legacy.max(natural_top).max(bottom_natural);
            let top_extra = (width - natural_top) / 3.0;
            let bottom_extra = (width - bottom_natural) / 2.0;
            TransportBlockPlan {
                width,
                row_height,
                top_widths: [
                    count_min + top_extra,
                    auto_min + top_extra,
                    loop_min + top_extra,
                ],
                bottom_widths: [punch_min + bottom_extra, click_min + bottom_extra],
                has_loop: true,
            }
        }
    }
}

pub(super) struct TransportBlockKeySpec {
    pub(super) id: TransportKeyId,
    pub(super) label: String,
    pub(super) on: bool,
    pub(super) style: EgKeyStyle,
    pub(super) enabled: bool,
}

pub(super) struct TransportBlockResponses {
    pub(super) count: egui::Response,
    pub(super) auto: egui::Response,
    pub(super) punch: egui::Response,
    pub(super) click: egui::Response,
    pub(super) loop_key: Option<egui::Response>,
}

pub(super) struct TransportKeyClick {
    pub(super) rect: Rect,
    pub(super) id: egui::Id,
}

impl egui::Widget for TransportKeyClick {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        ui.interact(self.rect, self.id, egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
    }
}

fn transport_cell_corner_radius(
    layout: &TransportBlockLayout,
    id: TransportKeyId,
) -> egui::CornerRadius {
    let r = EG_KEY_RADIUS;
    let mut radius = egui::CornerRadius::ZERO;
    match id {
        TransportKeyId::Count => radius.nw = r,
        TransportKeyId::Auto if layout.loop_key.is_none() => radius.ne = r,
        TransportKeyId::Loop => radius.ne = r,
        TransportKeyId::Punch => radius.sw = r,
        TransportKeyId::Click => radius.se = r,
        TransportKeyId::Auto => {}
    }
    radius
}

fn transport_key_palette(
    style: EgKeyStyle,
    on: bool,
    hovered: bool,
) -> (Color32, Color32, Color32) {
    match (style, on) {
        (EgKeyStyle::Primary, true) => (EG_EMBER, EG_EMBER_HI, EG_VOID),
        (EgKeyStyle::Primary, false) if hovered => (EG_COBALT_LO, EG_COBALT, EG_EMBER),
        (EgKeyStyle::Primary, false) => (EG_CARBON, EG_LINE2, EG_EMBER),
        (EgKeyStyle::Record, true) => (Color32::from_rgb(52, 8, 8), EG_REC, EG_BONE),
        (EgKeyStyle::Loop, true) => (
            EG_AMBER.gamma_multiply(0.13),
            if hovered {
                EG_COBALT
            } else {
                EG_AMBER.gamma_multiply(0.75)
            },
            EG_AMBER,
        ),
        (_, true) => (
            EG_EMBER_LO,
            if hovered {
                EG_COBALT
            } else {
                EG_EMBER.gamma_multiply(0.75)
            },
            EG_BONE,
        ),
        _ if hovered => (EG_COBALT_LO, EG_COBALT, EG_BONE),
        _ => (EG_CARBON, EG_LINE2, EG_BONE),
    }
}

fn paint_transport_block(
    ui: &egui::Ui,
    layout: &TransportBlockLayout,
    specs: &[TransportBlockKeySpec],
    responses: &TransportBlockResponses,
) {
    let painter = ui.painter();
    let disabled_alpha = ui.visuals().disabled_alpha();
    let response_for = |id: TransportKeyId| -> Option<&egui::Response> {
        match id {
            TransportKeyId::Count => Some(&responses.count),
            TransportKeyId::Auto => Some(&responses.auto),
            TransportKeyId::Punch => Some(&responses.punch),
            TransportKeyId::Click => Some(&responses.click),
            TransportKeyId::Loop => responses.loop_key.as_ref(),
        }
    };
    // Fills first, each clipped to its own cell by its exact rect. Adjacent
    // faces share an edge; one divider line is painted over every join.
    for spec in specs {
        let rect = layout.rect(spec.id);
        let response = response_for(spec.id);
        let pressed = response.is_some_and(|response| response.is_pointer_button_down_on());
        let hovered = response.is_some_and(|response| response.hovered()) || pressed;
        let (fill, _stroke, _text) = transport_key_palette(spec.style, spec.on, hovered);
        let mut cell_painter = painter.clone();
        if !spec.enabled {
            cell_painter.multiply_opacity(disabled_alpha);
        }
        cell_painter.rect_filled(rect, transport_cell_corner_radius(layout, spec.id), fill);
    }
    // One continuous outer border and one intentional divider per shared edge.
    painter.rect_stroke(
        layout.outer,
        egui::CornerRadius::same(EG_KEY_RADIUS),
        Stroke::new(1.0_f32, EG_LINE2),
        egui::StrokeKind::Inside,
    );
    let top_row = layout.top_row();
    let bottom_row = layout.bottom_row();
    let draw_vertical = |x: f32, top: f32, bottom: f32| {
        painter.line_segment(
            [Pos2::new(x, top), Pos2::new(x, bottom)],
            Stroke::new(1.0_f32, EG_LINE2),
        );
    };
    if layout.loop_key.is_some() {
        draw_vertical(layout.count.right(), top_row.top(), top_row.bottom());
        draw_vertical(layout.auto.right(), top_row.top(), top_row.bottom());
        draw_vertical(layout.punch.right(), bottom_row.top(), bottom_row.bottom());
    } else {
        // Arrangement shares the column edge down both rows.
        draw_vertical(layout.count.right(), top_row.top(), bottom_row.bottom());
    }
    let row_y = top_row.bottom();
    painter.line_segment(
        [
            Pos2::new(layout.outer.left(), row_y),
            Pos2::new(layout.outer.right(), row_y),
        ],
        Stroke::new(1.0_f32, EG_LINE2),
    );
    // Highlight, LED and legend sit above the shared faces and dividers.
    for spec in specs {
        let rect = layout.rect(spec.id);
        let response = response_for(spec.id);
        let pressed = response.is_some_and(|response| response.is_pointer_button_down_on());
        let hovered = response.is_some_and(|response| response.hovered()) || pressed;
        let (_fill, _stroke, text) = transport_key_palette(spec.style, spec.on, hovered);
        let text_color = if spec.style == EgKeyStyle::Record && !spec.on {
            EG_REC
        } else if spec.on && spec.style == EgKeyStyle::Toggle {
            EG_EMBER
        } else {
            text
        };
        let mut cell_painter = painter.clone();
        if !spec.enabled {
            cell_painter.multiply_opacity(disabled_alpha);
        }
        cell_painter.line_segment(
            [
                Pos2::new(rect.left() + 3.0, rect.top() + 1.5),
                Pos2::new(rect.right() - 3.0, rect.top() + 1.5),
            ],
            Stroke::new(1.0_f32, Color32::from_white_alpha(14)),
        );
        // Match eg_key's travel without shifting the tiled faces or their shared dividers.
        let travel = if spec.enabled && pressed { 1.0 } else { 0.0 };
        let content = rect.translate(Vec2::new(0.0, travel));
        let led_color = match spec.style {
            EgKeyStyle::Record => EG_REC,
            EgKeyStyle::Loop => EG_AMBER,
            _ => EG_EMBER,
        };
        if spec.style != EgKeyStyle::Primary && rect.width() >= 30.0 {
            eg_led(
                &cell_painter,
                Pos2::new(content.right() - 7.0, content.top() + 7.0),
                spec.on,
                led_color,
            );
        }
        cell_painter.text(
            content.center(),
            egui::Align2::CENTER_CENTER,
            &spec.label,
            eg_key_legend_font(&spec.label, rect.size()),
            text_color,
        );
    }
}

pub(super) fn transport_block_ui(
    ui: &mut egui::Ui,
    layout: &TransportBlockLayout,
    specs: &[TransportBlockKeySpec],
) -> TransportBlockResponses {
    let spec_for = |id: TransportKeyId| {
        specs
            .iter()
            .find(|spec| spec.id == id)
            .unwrap_or_else(|| panic!("transport key {id:?} missing from layout"))
    };
    let base_id = ui.id();
    let key_id = |id: TransportKeyId| base_id.with(("transport_key", id.slug()));
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(egui::Id::new("ux19_01_transport_layout"), layout.clone());
        let order: Vec<TransportKeyId> = if layout.loop_key.is_some() {
            vec![
                TransportKeyId::Count,
                TransportKeyId::Auto,
                TransportKeyId::Punch,
                TransportKeyId::Loop,
                TransportKeyId::Click,
            ]
        } else {
            vec![
                TransportKeyId::Count,
                TransportKeyId::Punch,
                TransportKeyId::Auto,
                TransportKeyId::Click,
            ]
        };
        let ids: Vec<(TransportKeyId, egui::Id)> =
            order.iter().map(|&id| (id, key_id(id))).collect();
        data.insert_temp(egui::Id::new("ux19_01_transport_ids"), ids);
    });
    let mut interact = |id: TransportKeyId| {
        let spec = spec_for(id);
        let rect = layout.rect(id);
        let widget = TransportKeyClick {
            rect,
            id: key_id(id),
        };
        let response = ui.add_enabled(spec.enabled, widget);
        if !spec.enabled {
            // egui's hit test removes a disabled widget's click sense and then
            // falls back to the closest enabled widget within five points, so
            // a press on a disabled face near its edge would trigger AUTO,
            // CLICK, Loop or the neighbouring RECORD key. Shield the exact
            // disabled rect with a locally ignored, non-focusable click sense:
            // it resolves the hit first, keeps enabled edges and wheel/hover
            // behavior intact, and adds no Tab stop or global setting change.
            let shield_id = base_id.with(("transport_key_shield", id.slug()));
            let _ = ui.interact(rect, shield_id, egui::Sense::CLICK);
        }
        response
    };
    // Register interactions in the same order as the previous two-column
    // layout so Tab focus order and shortcut ownership stay unchanged.
    let (count, auto, punch, click, loop_key) = if layout.loop_key.is_some() {
        let count = interact(TransportKeyId::Count);
        let auto = interact(TransportKeyId::Auto);
        let punch = interact(TransportKeyId::Punch);
        let loop_key = interact(TransportKeyId::Loop);
        let click = interact(TransportKeyId::Click);
        (count, auto, punch, click, Some(loop_key))
    } else {
        let count = interact(TransportKeyId::Count);
        let punch = interact(TransportKeyId::Punch);
        let auto = interact(TransportKeyId::Auto);
        let click = interact(TransportKeyId::Click);
        (count, auto, punch, click, None)
    };
    let responses = TransportBlockResponses {
        count,
        auto,
        punch,
        click,
        loop_key,
    };
    paint_transport_block(ui, layout, specs, &responses);
    responses
}
