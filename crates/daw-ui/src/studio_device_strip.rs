// SPDX-License-Identifier: GPL-3.0-or-later
// The device strip: one row of boxes, all of one height. Every box is laid out
// at `DEVICE_HEIGHT` and the whole row is then zoomed to fill the panel, so
// dragging the panel taller makes every device larger in the same proportions
// and never leaves empty space under one of them.

use super::*;
use egui::emath::TSTransform;

/// The height a device face is designed for. A box is never shorter, and at
/// most one zoom step taller.
pub(super) const DEVICE_HEIGHT: f32 = 324.0;
/// Space between a box and its contents, at the sides and the bottom.
pub(super) const BOX_PAD: f32 = 8.0;
const HEADER_HEIGHT: f32 = 34.0;
const HEADER_ROW: f32 = 24.0;
/// Room for the grip that the channel draws at the left of an effect's header.
pub(super) const GRIP_WIDTH: f32 = 26.0;
/// Room for the X at the right of a header.
const CLOSE_WIDTH: f32 = 26.0;

/// Zoom moves in steps, so text keeps to a few sizes and stays sharp.
const ZOOM_STEP: f32 = 0.05;
/// Below this the labels can't be read. The strip scrolls instead.
const MIN_ZOOM: f32 = 0.7;

/// The largest zoom step at which a box of `design` height fits in `room`.
fn strip_zoom(room: f32, design: f32) -> f32 {
    ((room / design / ZOOM_STEP + 1.0e-3).floor() * ZOOM_STEP).max(MIN_ZOOM)
}

/// Draw a row of devices that fills the rest of `ui`. `add` gets the zoomed
/// ui and the height for its boxes.
pub(super) fn device_strip<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui, f32) -> R) -> R {
    let room = ui.available_rect_before_wrap();
    ui.allocate_rect(room, Sense::hover());
    // Rusty's scroll bar floats. Keep the boxes and their borders clear of it.
    let style = ui.spacing().scroll;
    let bar = style.bar_inner_margin + style.bar_width + style.bar_outer_margin;
    let zoom = strip_zoom(room.height(), DEVICE_HEIGHT + bar);
    scaled_device(ui, room, zoom, |strip| {
        let height = (room.height() / zoom - bar).max(DEVICE_HEIGHT);
        add(strip, height)
    })
}

/// Keep paint, clipping, pointer coordinates and text rasterization together.
pub(super) fn scaled_device<R>(
    ui: &mut egui::Ui,
    room: Rect,
    zoom: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let to_screen = TSTransform::new(room.min.to_vec2() * (1.0 - zoom), zoom);
    let from_screen = to_screen.inverse();
    let ctx = ui.ctx().clone();
    // An area of its own, because egui asks for the area under the pointer
    // before it scrolls or shows help. It only claims the space: the contents
    // are drawn by a child of `ui`, which also gives them their ids.
    let area = ui.id().with("device-strip");
    let local = from_screen * room;
    egui::Area::new(area)
        .order(ui.layer_id().order)
        .fixed_pos(local.min)
        .constrain(false)
        .movable(false)
        .sense(Sense::hover())
        .fade_in(false)
        .show(&ctx, |ui| ui.allocate_space(local.size()));
    let layer = egui::LayerId::new(ui.layer_id().order, area);
    ctx.set_sublayer(ui.layer_id(), layer);
    // egui forgets that at the end of the frame, and the keys of the next one
    // ask before anything is drawn.
    ctx.data_mut(|data| data.insert_temp(area.with("lies in"), ui.layer_id()));
    ctx.set_transform_layer(layer, to_screen);
    let mut strip = ui.new_child(egui::UiBuilder::new().layer_id(layer).max_rect(local));
    strip.set_clip_rect(from_screen * ui.clip_rect().intersect(room));
    let result = add(&mut strip);
    if zoom != 1.0 {
        sharpen_text(&ctx, layer, zoom);
    }
    result
}

/// The window or panel that a layer belongs to: a zoomed face lies in the one
/// that draws it.
pub(super) fn window_of(ctx: &egui::Context, layer: egui::LayerId) -> egui::LayerId {
    ctx.memory(|memory| window_in(memory, layer))
}

/// `window_of` for a reader that has the memory open.
pub(super) fn window_in(memory: &egui::Memory, mut layer: egui::LayerId) -> egui::LayerId {
    while let Some(parent) = memory.data.get_temp(layer.id.with("lies in")) {
        layer = parent;
    }
    layer
}

/// egui zooms a layer by stretching its text. Lay the text out again at the
/// size it is shown at, so it is as sharp as anywhere else.
fn sharpen_text(ctx: &egui::Context, layer: egui::LayerId, zoom: f32) {
    let mut list = ctx.graphics_mut(|graphics| std::mem::take(graphics.entry(layer)));
    ctx.fonts_mut(|fonts| {
        for index in 0..list.next_idx().0 {
            list.mutate_shape(egui::layers::ShapeIdx(index), |clipped| {
                sharpen_shape(fonts, &mut clipped.shape, zoom);
            });
        }
    });
    ctx.graphics_mut(|graphics| *graphics.entry(layer) = list);
}

fn sharpen_shape(fonts: &mut egui::epaint::FontsView<'_>, shape: &mut egui::Shape, zoom: f32) {
    match shape {
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                sharpen_shape(fonts, shape, zoom);
            }
        }
        egui::Shape::Text(text) => {
            let mut job = (*text.galley.job).clone();
            job.wrap.max_width *= zoom;
            job.first_row_min_height *= zoom;
            for section in &mut job.sections {
                section.leading_space *= zoom;
                section.format.font_id.size *= zoom;
                section.format.extra_letter_spacing *= zoom;
                section.format.line_height = section.format.line_height.map(|size| size * zoom);
                section.format.underline.width *= zoom;
                section.format.strikethrough.width *= zoom;
            }
            let sharp = fonts.layout_job(job);
            // Rounding may break a line at another word. Then keep the layout
            // that the box was measured with.
            if sharp.rows.len() != text.galley.rows.len() || sharp.elided != text.galley.elided {
                return;
            }
            let (pos, underline) = (text.pos, text.underline);
            text.galley = sharp;
            text.transform(TSTransform::from_scaling(1.0 / zoom));
            (text.pos, text.underline) = (pos, underline);
        }
        _ => {}
    }
}

/// `rect` of a widget in `ui`, in window coordinates.
pub(super) fn to_screen(ui: &egui::Ui, rect: Rect) -> Rect {
    match ui.ctx().layer_transform_to_global(ui.layer_id()) {
        Some(transform) => transform * rect,
        None => rect,
    }
}

/// A pointer position from the window, in the coordinates of `ui`.
pub(super) fn from_screen(ui: &egui::Ui, pos: Pos2) -> Pos2 {
    match ui.ctx().layer_transform_from_global(ui.layer_id()) {
        Some(transform) => transform * pos,
        None => pos,
    }
}

/// The frame every device shares: a border, a header band and the contents.
/// `selected` is `None` for a box that can't be selected. Returns the box, which
/// reports clicks beside its controls, and what `draw` returned.
pub(super) fn device_box<R>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    size: Vec2,
    selected: Option<bool>,
    draw: impl FnOnce(&mut egui::Ui) -> R,
) -> (egui::Response, R) {
    let sense = if selected.is_some() {
        Sense::CLICK
    } else {
        Sense::hover()
    };
    let selected = selected == Some(true);
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, EG_CARBON);
    let band = rect.with_max_y(rect.top() + HEADER_HEIGHT);
    let top = egui::CornerRadius {
        nw: 4,
        ne: 4,
        sw: 0,
        se: 0,
    };
    let ground = if selected { EG_EMBER_LO } else { EG_GRAPHITE };
    painter.rect_filled(band, top, ground);
    let line = Stroke::new(1.0_f32, EG_LINE2);
    painter.hline(band.x_range(), band.bottom(), line);
    let edge = if selected {
        Stroke::new(2.0_f32, EG_EMBER)
    } else {
        line
    };
    painter.rect_stroke(rect, 4.0, edge, egui::StrokeKind::Inside);
    let inner = Rect::from_min_max(
        rect.min + Vec2::new(BOX_PAD, (HEADER_HEIGHT - HEADER_ROW) / 2.0),
        rect.max - Vec2::splat(BOX_PAD),
    );
    let mut contents = ui.new_child(
        egui::UiBuilder::new()
            .id(ui.id().with(id))
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    contents.set_clip_rect(ui.clip_rect().intersect(rect.shrink(1.0)));
    contents.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);
    // A click on a label selects the device instead of the label's text.
    contents.style_mut().interaction.selectable_labels = false;
    let result = draw(&mut contents);
    #[cfg(test)]
    note_overflow(ui, contents.min_rect().max - inner.max);
    (response, result)
}

/// What the user clicked in a device's box.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BoxClick {
    /// Its name or a place beside its controls. With shift it selects a range.
    Face,
    /// One of its controls, which also had its own effect.
    Control,
}

/// Whether the box `frame` of a device was clicked. `name` is a name in it
/// that takes clicks itself. A control counts from the press, because a knob
/// is dragged. The X is not part of the device: it removes it.
pub(super) fn box_click(
    ui: &egui::Ui,
    frame: &egui::Response,
    name: Option<&egui::Response>,
) -> Option<BoxClick> {
    let on_face = |found: fn(&egui::Response) -> bool| found(frame) || name.is_some_and(found);
    if on_face(egui::Response::clicked) {
        return Some(BoxClick::Face);
    }
    if on_face(egui::Response::is_pointer_button_down_on) {
        return None;
    }
    let pressed = ui.input(|input| {
        let press = input.pointer.primary_pressed();
        press.then(|| input.pointer.interact_pos()).flatten()
    })?;
    let at = from_screen(ui, pressed);
    let shown = frame.rect.intersect(ui.clip_rect());
    let inside = shown.contains(at)
        && !close_place(frame.rect).contains(at)
        // Not through a menu or a window in front of the box.
        && ui.ctx().layer_id_at(pressed) == Some(ui.layer_id());
    inside.then_some(BoxClick::Control)
}

fn close_place(frame: Rect) -> Rect {
    Rect::from_min_size(
        Pos2::new(frame.right() - 30.0, frame.top() + 5.0),
        Vec2::splat(HEADER_ROW),
    )
}

/// The X at the top right of a device's box. Returns whether it was clicked.
/// `lock` says why the device has to stay for now.
pub(super) fn device_close(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    frame: Rect,
    lock: Option<&str>,
) -> bool {
    let help = "remove this device. undo restores it. or select it and press delete.";
    close_at(
        ui,
        id,
        close_place(frame),
        lock.unwrap_or(help),
        lock.is_some(),
    )
}

/// An X that removes what it belongs to: a box, or a row inside a rack.
/// `locked` shows it dim and without effect, and `help` then says why.
pub(super) fn close_at(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    place: Rect,
    help: &str,
    locked: bool,
) -> bool {
    let sense = if locked {
        Sense::hover()
    } else {
        Sense::click()
    };
    let response = ui.interact(place, ui.id().with(("remove", id)), sense);
    let ink = if locked {
        EG_SMOKE
    } else if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(place.shrink(1.0), 3.0, EG_LINE2);
        EG_BONE
    } else {
        EG_ASH
    };
    eg_glyph_icon(ui.painter(), place.shrink(7.0), EgGlyph::Close, ink);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, !locked, "remove device")
    });
    response.help("REMOVE", help).clicked()
}

/// What the right-click menu of a device's box asks for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BoxMenu {
    /// Turn the device off, or on again.
    Power,
    Group,
    Remove,
}

/// What the menu of a box shows.
pub(super) struct BoxMenuRows<'a> {
    /// What the device is, such as "effect", and its name.
    pub(super) kind: &'a str,
    pub(super) name: &'a str,
    /// How many highlighted devices the rows act on, this one among them.
    pub(super) several: usize,
    /// Whether the device is on, when it can be turned off.
    pub(super) on: Option<bool>,
    pub(super) can_group: bool,
    /// Why the device has to stay for now.
    pub(super) lock: Option<&'a str>,
}

/// The right-click menu of a device's box: the actions of its header keys,
/// each with the key that does the same. Returns the row that was clicked.
/// `opens` says whether this frame's right-click was on a place of the box
/// that opens it.
pub(super) fn box_menu(
    frame: &egui::Response,
    name: Option<&egui::Response>,
    opens: bool,
    rows: BoxMenuRows<'_>,
) -> Option<BoxMenu> {
    let mut picked = None;
    let (kind, head) = if rows.several > 1 {
        menu_subject("device", rows.name, rows.several)
    } else {
        (rows.kind, rows.name.into())
    };
    let on_box = match name {
        Some(name) => frame.union(name.clone()),
        None => frame.clone(),
    };
    // As `Response::context_menu`, with the caller's word on where it opens.
    let open = if opens {
        Some(egui::SetOpenCommand::Bool(true))
    } else if on_box.clicked() {
        Some(egui::SetOpenCommand::Bool(false))
    } else {
        None
    };
    let popup = egui::Popup::menu(&on_box)
        .open_memory(open)
        .at_pointer_fixed();
    eg_context_popup(popup, kind, &head, |ui| {
        // A rule parts rows that differ, not the head from a single row.
        let mut above = false;
        let mut row = |ui: &mut egui::Ui, item: EgMenuItem<'_>, help: &str, action| {
            if ui.add(item).help("DEVICE", help).clicked() {
                picked = Some(action);
                ui.close();
            }
        };
        if let Some(on) = rows.on.filter(|_| rows.several == 1) {
            let label = if on { "turn off" } else { "turn on" };
            let help = "let the sound pass this device unchanged, or use it again.";
            row(ui, EgMenuItem::new(label), help, BoxMenu::Power);
            above = true;
        }
        if rows.can_group {
            let help = "put the highlighted effects into one rack.";
            let item = EgMenuItem::new("group").keys("ctrl+g");
            row(ui, item, help, BoxMenu::Group);
            above = true;
        }
        if above {
            eg_menu_rule(ui);
        }
        let help = rows
            .lock
            .unwrap_or("remove what is highlighted. undo restores it.");
        ui.add_enabled_ui(rows.lock.is_none(), |ui| {
            let item = EgMenuItem::new("remove").keys("del");
            row(ui, item, help, BoxMenu::Remove);
        });
    });
    picked
}

/// JUNE-6, LDR-3 and Rusty Tines 73 keep their faces as they are: nothing of
/// the workstation opens from inside them.
pub(super) fn keeps_its_face(track: &Track) -> bool {
    let kept = [
        daw_core::JUNE6_BANK,
        daw_core::LDR3_BANK,
        daw_core::TINES73_BANK,
    ];
    let instrument = track.instrument.as_ref();
    instrument.is_some_and(|instrument| kept.contains(&instrument.bank.as_str()))
}

/// Whether the pointer of a click on the box `frame` is on its header band or
/// its edge, not on the face inside.
pub(super) fn on_header_or_edge(frame: &egui::Response) -> bool {
    let face = frame
        .rect
        .shrink(BOX_PAD)
        .with_min_y(frame.rect.top() + HEADER_HEIGHT);
    let at = frame.interact_pointer_pos();
    at.is_some_and(|at| !face.contains(at))
}

/// The first row of a box. What follows starts under the header band. `grip`
/// and `close` keep room for what the strip draws at its ends.
pub(super) fn device_header<R>(
    ui: &mut egui::Ui,
    grip: bool,
    close: bool,
    draw: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let close = if close { CLOSE_WIDTH } else { 0.0 };
    let size = Vec2::new(ui.available_width() - close, HEADER_ROW);
    let row = egui::Layout::left_to_right(egui::Align::Center);
    let result = ui
        .allocate_ui_with_layout(size, row, |ui| {
            ui.set_min_size(size);
            ui.spacing_mut().interact_size.y = 22.0;
            ui.spacing_mut().button_padding = Vec2::new(8.0, 2.0);
            if grip {
                ui.add_space(GRIP_WIDTH);
            }
            draw(ui)
        })
        .inner;
    ui.add_space((HEADER_HEIGHT - HEADER_ROW) / 2.0 + BOX_PAD - ui.spacing().item_spacing.y);
    result
}

/// A device's name in its header, cut short when the keys need the room.
pub(super) fn device_title(name: &str) -> egui::RichText {
    egui::RichText::new(name)
        .font(eg_display(16.0))
        .color(EG_BONE)
}

/// Contents that can be longer than a box, such as a plug-in's parameters.
pub(super) fn device_scroll<R>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    draw: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let room = ui.available_size().max(Vec2::ZERO);
    // Sideways wheel input belongs to the strip unless this face overflows.
    ui.style_mut().always_scroll_the_only_direction = false;
    let output = egui::ScrollArea::both()
        .id_salt(id)
        .max_width(room.x)
        .max_height(room.y)
        .min_scrolled_width(0.0)
        .min_scrolled_height(0.0)
        .scroll_source(CHANNEL_SCROLL_SOURCE)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // A face exactly as wide as its box can end up wider by a rounding
            // error, and would then take every sideways wheel turn.
            ui.set_max_width(room.x - 1.0);
            draw(ui)
        });
    #[cfg(test)]
    note_overflow(ui, output.content_size - output.inner_rect.size());
    output.inner
}

/// How far contents reached past their box or its scroll area, for tests.
#[cfg(test)]
fn note_overflow(ui: &egui::Ui, past: Vec2) {
    if past.x > 1.0 || past.y > 1.0 {
        let id = egui::Id::new("device-overflow");
        ui.data_mut(|data| data.get_temp_mut_or_default::<Vec<Vec2>>(id).push(past));
    }
}

#[cfg(test)]
#[path = "studio_device_strip_tests.rs"]
pub(super) mod device_strip_tests;
