// SPDX-License-Identifier: GPL-3.0-or-later
// The one look of every right-click menu: a head that says what the menu acts
// on, flat rows, the key that does the same job as caps at the right end, and
// a cobalt bracket on the row under the pointer. The FILE, EDIT and VIEW menus
// and the buttons of the delete questions use the same row.

use super::*;

/// Height of a key cap, and the space between two caps.
const CAP_H: f32 = 16.0;
const CAP_GAP: f32 = 3.0;
/// Room in front of a row's name for its mark: a radio dot or a colour.
const MARK_W: f32 = 18.0;
/// Room at the right end for the arrow of a row that opens another menu.
const ARROW_W: f32 = 14.0;
/// Longest name in the head of a menu before it is cut.
const HEAD_NAME: usize = 28;

/// Open `response`'s right-click menu. `kind` is the sort of thing the menu
/// acts on and `name` which one, so that a menu beside a highlighted channel
/// still says whose it is.
pub(super) fn eg_context_menu(
    response: &egui::Response,
    kind: &str,
    name: &str,
    rows: impl FnOnce(&mut egui::Ui),
) {
    response.context_menu(|ui| {
        eg_menu_rows(ui);
        menu_head(ui, kind, name);
        rows(ui);
    });
}

/// The same for a popup that a caller had to set up by itself.
pub(super) fn eg_context_popup(
    popup: egui::Popup<'_>,
    kind: &str,
    name: &str,
    rows: impl FnOnce(&mut egui::Ui),
) {
    popup.show(|ui| {
        eg_menu_rows(ui);
        menu_head(ui, kind, name);
        rows(ui);
    });
}

/// A row that opens another menu beside this one.
pub(super) fn eg_submenu(
    ui: &mut egui::Ui,
    row: EgMenuItem<'_>,
    rows: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let row = EgMenuItem { opens: true, ..row };
    let response = ui.add(row);
    egui::containers::menu::SubMenu::new().show(ui, &response, |ui| {
        eg_menu_rows(ui);
        rows(ui);
    });
    response
}

/// Rows sit edge to edge: their own height is the rhythm.
pub(super) fn eg_menu_rows(ui: &mut egui::Ui) {
    eg_menu_body(ui);
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.spacing_mut().button_padding.x = 10.0;
}

/// A dim line of text between rows.
pub(super) fn eg_menu_note(ui: &mut egui::Ui, text: &str) {
    ui.horizontal(|ui| {
        // A menu is measured before it is shown, and a row counts for less then.
        ui.set_min_height(ui.spacing().interact_size.y);
        ui.add_space(ui.spacing().button_padding.x);
        ui.label(egui::RichText::new(text).font(eg_mono(10.0)).color(EG_ASH));
        ui.add_space(ui.spacing().button_padding.x);
    });
}

/// A row of values to set inside a menu. They are boxed, because a menu
/// otherwise draws a field like a line of text.
pub(super) fn eg_menu_fields<R>(ui: &mut egui::Ui, fields: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let row = ui.horizontal(|ui| {
        ui.add_space(ui.spacing().button_padding.x);
        let idle = &mut ui.visuals_mut().widgets.inactive;
        idle.weak_bg_fill = EG_GRAPHITE;
        idle.bg_stroke = Stroke::new(1.0_f32, EG_LINE2);
        fields(ui)
    });
    ui.add_space(4.0);
    row.inner
}

fn menu_head(ui: &mut egui::Ui, kind: &str, name: &str) {
    let mut shown: String = name.chars().take(HEAD_NAME).collect();
    if shown.len() < name.len() {
        shown.push('…');
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add_space(ui.spacing().button_padding.x);
        if !kind.is_empty() {
            let kind = egui::RichText::new(kind).font(eg_mono(10.0)).color(EG_ASH);
            ui.add(egui::Label::new(kind).selectable(false));
        }
        if !shown.is_empty() {
            let name = egui::RichText::new(shown)
                .font(eg_mono(10.0))
                .color(EG_BONE);
            ui.add(egui::Label::new(name).selectable(false));
        }
        ui.add_space(ui.spacing().button_padding.x);
    });
    eg_menu_rule(ui);
}

/// The head of a menu that is about one thing, or about `several` highlighted
/// ones: "clip Keys", or "3 clips".
pub(super) fn menu_subject<'a>(
    kind: &'a str,
    name: &'a str,
    several: usize,
) -> (&'a str, std::borrow::Cow<'a, str>) {
    if several > 1 {
        ("", format!("{several} {kind}s").into())
    } else {
        (kind, name.into())
    }
}

/// How many highlighted things a menu on `id` is about: all, or just the one.
pub(super) fn several_with(highlighted: &[u64], id: u64) -> usize {
    if highlighted.contains(&id) {
        highlighted.len()
    } else {
        1
    }
}

/// A name inside a row, short enough for the menu to keep its width.
pub(super) fn menu_name(name: &str) -> String {
    const LONGEST: usize = 16;
    if name.chars().count() <= LONGEST {
        return format!("‘{name}’");
    }
    let start: String = name.chars().take(LONGEST - 1).collect();
    format!("‘{}…’", start.trim_end())
}

const WITHOUT_KEYS: &str = "menu without keys";

/// Rows without their keys, for a menu inside the menu of something else: the
/// keys act on that other thing.
pub(super) fn eg_menu_without_keys(ui: &mut egui::Ui, rows: impl FnOnce(&mut egui::Ui)) {
    let stack = egui::UiStackInfo::default().with_tag(WITHOUT_KEYS);
    ui.scope_builder(egui::UiBuilder::new().ui_stack_info(stack), rows);
}

fn keys_are_hidden(ui: &egui::Ui) -> bool {
    ui.stack()
        .iter()
        .any(|stack| stack.tags().contains(WITHOUT_KEYS))
}

/// The line between two groups of rows.
pub(super) fn eg_menu_rule(ui: &mut egui::Ui) {
    ui.add(egui::Separator::default().spacing(EG_GRID));
}

/// The legends of a shortcut such as `ctrl+shift+z`, one per key, in capitals
/// like the keys of a keyboard.
fn cap_legends(keys: &str) -> impl Iterator<Item = String> + '_ {
    keys.split('+')
        .filter(|key| !key.is_empty())
        .map(str::to_uppercase)
}

fn cap_text(painter: &egui::Painter, legend: String, ink: Color32) -> std::sync::Arc<egui::Galley> {
    painter.layout_no_wrap(legend, eg_mono(10.0), ink)
}

fn cap_width(text: &egui::Galley) -> f32 {
    (text.size().x + 8.0).ceil().max(CAP_H)
}

/// Width of the caps that `paint_caps` draws for a shortcut.
fn caps_width(painter: &egui::Painter, keys: &str) -> f32 {
    let caps: f32 = cap_legends(keys)
        .map(|legend| cap_width(&cap_text(painter, legend, Color32::PLACEHOLDER)) + CAP_GAP)
        .sum();
    (caps - CAP_GAP).max(0.0)
}

/// A shortcut as key caps that end at `right`: one cap for each key. `touched`
/// lights them together with the row under the pointer.
fn paint_caps(painter: &egui::Painter, right: Pos2, keys: &str, touched: bool) {
    let (line, ink) = if touched {
        (EG_ASH, EG_BONE)
    } else {
        (EG_LINE2, EG_ASH)
    };
    let mut left = (right.x - caps_width(painter, keys)).round();
    let top = (right.y - CAP_H * 0.5).round();
    for legend in cap_legends(keys) {
        let text = cap_text(painter, legend, ink);
        let cap = Rect::from_min_size(Pos2::new(left, top), Vec2::new(cap_width(&text), CAP_H));
        painter.rect(
            cap,
            3.0,
            EG_GRAPHITE,
            Stroke::new(1.0_f32, line),
            egui::StrokeKind::Inside,
        );
        painter.galley(cap.center() - text.size() * 0.5, text, ink);
        left = cap.right() + CAP_GAP;
    }
}

/// A row in a menu, or a button in a question: its name and, when a key does
/// the same job, that key as caps at the right end. Every menu that names a
/// shortcut uses this row, so keys look the same everywhere.
#[must_use = "add it to a ui with ui.add"]
pub(super) struct EgMenuItem<'a> {
    label: std::borrow::Cow<'a, str>,
    keys: &'a str,
    value: Option<(&'a str, bool)>,
    selected: bool,
    radio: Option<bool>,
    swatch: Option<Option<Color32>>,
    tick: Option<bool>,
    framed: bool,
    opens: bool,
}

impl<'a> EgMenuItem<'a> {
    pub(super) fn new(label: impl Into<std::borrow::Cow<'a, str>>) -> Self {
        Self {
            label: label.into(),
            keys: "",
            value: None,
            selected: false,
            radio: None,
            swatch: None,
            tick: None,
            framed: false,
            opens: false,
        }
    }

    /// The shortcut that does the same, written like `ctrl+shift+z`.
    pub(super) fn keys(mut self, keys: &'a str) -> Self {
        self.keys = keys;
        self
    }

    /// The state of a switch at the right end, such as `on`; `lit` while on.
    pub(super) fn value(mut self, value: &'a str, lit: bool) -> Self {
        self.value = Some((value, lit));
        self
    }

    /// A switch, written as `on` or `off` at the right end.
    pub(super) fn switch(self, on: bool) -> Self {
        self.value(if on { "on" } else { "off" }, on)
    }

    /// This row is the current choice of its list.
    pub(super) fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// A radio dot in front of the name, filled when this row is the choice.
    pub(super) fn radio(mut self, on: bool) -> Self {
        self.radio = Some(on);
        self
    }

    /// A square in front of the name for a row that chooses a colour: filled
    /// with the colour, or an empty outline for "no colour of its own".
    pub(super) fn swatch(mut self, color: Option<Color32>) -> Self {
        self.swatch = Some(color);
        self
    }

    /// A tick box in front of the name.
    pub(super) fn tick(mut self, on: bool) -> Self {
        self.tick = Some(on);
        self
    }

    /// Boxed like a key even when idle: for the buttons of a question.
    pub(super) fn framed(mut self) -> Self {
        self.framed = true;
        self
    }
}

/// The type of every row's name, in the menu bar and in right-click menus.
fn menu_row_font() -> FontId {
    eg_legend_font(12.0)
}

impl egui::Widget for EgMenuItem<'_> {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let Self {
            label,
            keys,
            value,
            selected,
            radio,
            swatch,
            tick,
            framed,
            opens,
        } = self;
        let keys = if keys_are_hidden(ui) { "" } else { keys };
        let padding = ui.spacing().button_padding;
        let name = ui.painter().layout_no_wrap(
            label.as_ref().to_owned(),
            menu_row_font(),
            Color32::PLACEHOLDER,
        );
        let state = value.map(|(text, lit)| {
            let color = if lit { EG_EMBER } else { EG_ASH };
            ui.painter()
                .layout_no_wrap(text.to_owned(), eg_mono(11.0), color)
        });
        let lead = if radio.is_some() || swatch.is_some() || tick.is_some() {
            MARK_W
        } else {
            0.0
        };
        let arrow = if opens { ARROW_W } else { 0.0 };
        let tail = caps_width(ui.painter(), keys)
            + state.as_ref().map_or(0.0, |text| text.size().x)
            + arrow;
        let gap = if tail > 0.0 { EG_GRID * 2.0 } else { 0.0 };
        let desired = Vec2::new(
            padding.x * 2.0 + lead + name.size().x + gap + tail,
            (name.size().y + padding.y * 2.0).max(ui.spacing().interact_size.y),
        );
        let (rect, response) = ui.allocate_at_least(desired, Sense::click());
        let chosen = selected || radio == Some(true) || tick == Some(true);
        let enabled = ui.is_enabled();
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Button, enabled, chosen, label.as_ref())
        });
        if !ui.is_rect_visible(rect) {
            return response;
        }
        let touched = response.hovered()
            || response.is_pointer_button_down_on()
            || response.has_focus()
            || opens && submenu_is_open(ui, &response);
        let painter = ui.painter();
        if framed {
            let visuals = ui.style().interact(&response);
            painter.rect(
                rect.expand(visuals.expansion),
                visuals.corner_radius,
                visuals.weak_bg_fill,
                visuals.bg_stroke,
                egui::StrokeKind::Inside,
            );
        } else if touched {
            // The pointer row lights cobalt (owner, 13 Dec 2026) and wears the
            // bracket of Rusty's lists.
            painter.rect_filled(rect, 0.0, EG_COBALT_LO);
            painter.rect_filled(
                Rect::from_min_size(rect.min, Vec2::new(2.0, rect.height())),
                0.0,
                EG_COBALT,
            );
        }
        let ink = if chosen { EG_EMBER } else { EG_BONE };
        let middle = rect.center().y;
        let left = rect.left() + padding.x;
        if let Some(on) = radio {
            let center = Pos2::new(left + 5.0, middle.round());
            if on {
                painter.circle_filled(center, 4.0, EG_EMBER);
            } else {
                painter.circle_stroke(center, 3.5, Stroke::new(1.0_f32, EG_ASH));
            }
        }
        if let Some(color) = swatch {
            let square =
                Rect::from_center_size(Pos2::new(left + 5.0, middle.round()), Vec2::splat(10.0));
            match color {
                Some(color) => {
                    painter.rect_filled(square, 0.0, color);
                }
                None => {
                    painter.rect_stroke(
                        square,
                        0.0,
                        Stroke::new(1.0_f32, EG_ASH),
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
        if let Some(on) = tick {
            let square =
                Rect::from_center_size(Pos2::new(left + 6.0, middle.round()), Vec2::splat(12.0));
            let edge = if on { EG_EMBER } else { EG_ASH };
            painter.rect_stroke(
                square,
                0.0,
                Stroke::new(1.0_f32, edge),
                egui::StrokeKind::Inside,
            );
            if on {
                let stroke = Stroke::new(2.0_f32, EG_EMBER);
                let foot = square.center() + Vec2::new(-1.0, 3.0);
                painter.line_segment([foot + Vec2::new(-2.5, -2.5), foot], stroke);
                painter.line_segment([foot, foot + Vec2::new(4.0, -6.0)], stroke);
            }
        }
        painter.galley(
            Pos2::new(left + lead, middle - name.size().y * 0.5),
            name,
            ink,
        );
        let right = Pos2::new(rect.right() - padding.x - arrow, middle);
        paint_caps(painter, right, keys, touched);
        if let Some(text) = state {
            let at = Pos2::new(right.x - text.size().x, middle - text.size().y * 0.5);
            painter.galley(at, text, EG_ASH);
        }
        if opens {
            let tip = Pos2::new(rect.right() - padding.x, middle);
            let stroke = Stroke::new(1.5_f32, if touched { EG_BONE } else { EG_ASH });
            for side in [-4.0, 4.0] {
                painter.line_segment([tip, tip + Vec2::new(-4.0, side)], stroke);
            }
        }
        response
    }
}

/// Whether the menu of this row stands open beside it.
fn submenu_is_open(ui: &egui::Ui, response: &egui::Response) -> bool {
    use egui::containers::menu::{MenuState, SubMenu};
    let id = SubMenu::id_from_widget_id(response.id);
    MenuState::from_ui(ui, |state, _| state.open_item == Some(id))
}

/// Whether a menu, or a window that waits for an answer, is open. Delete and
/// Backspace then belong to it, never to what lies behind it. Not the delete
/// questions: `delete_question_open` knows about them in the same frame, while
/// egui still counts a window that just closed.
pub(super) fn dialog_or_menu_open(ctx: &egui::Context) -> bool {
    if egui::Popup::is_any_open(ctx) {
        return true;
    }
    let questions = [
        egui::Id::new("slate_delete_track"),
        egui::Id::new("delete_clip_dialog"),
        eg_window_id("can't undo fully"),
    ];
    // Asked many times in a frame: nothing here allocates.
    ctx.memory(|memory| {
        memory.top_modal_layer().is_some()
            || memory.layer_ids().any(|layer| {
                let window = window_in(memory, layer);
                window.order == egui::Order::Middle
                    && memory.areas().is_visible(&layer)
                    && !stands_beside_the_edit(window.id)
                    && !questions.contains(&window.id)
            })
    })
}

/// Whether the window only stands beside the edit, so the keys go on working.
/// The export shows how far it is and then what it measured: he can play
/// meanwhile.
pub(super) fn stands_beside_the_edit(window: egui::Id) -> bool {
    [
        egui::Id::new("studio_song_markers_window"),
        eg_window_id("history"),
        eg_window_id("midi mappings"),
        eg_window_id("june-6"),
        eg_window_id("exporting"),
        eg_window_id("export complete"),
    ]
    .contains(&window)
        || is_device_window(window)
}

#[cfg(test)]
#[path = "studio_menu_tests.rs"]
mod menu_tests;
