// SPDX-License-Identifier: GPL-3.0-or-later
//! What a double-click is: two quick clicks on one place of one surface.
//!
//! egui counts clicks for the whole window. A click anywhere just before makes
//! the second click of a pair the third, and a third click is no double-click.
//! It also keeps only the newest place of the pointer in a frame, and one
//! click. Here each click has its own place, in the order in which they came.

use super::*;
use egui::{Event, PointerButton};

/// The last click: on what, when, where, and whether it was already the
/// second one or a later one.
type LastClick = (egui::Id, f64, Pos2, bool);

/// The clicks on `response` in this frame: where the button came up. A click
/// with the keyboard has no place and is not in here.
pub(super) fn clicks_on(response: &egui::Response) -> Vec<Pos2> {
    if !response.clicked_by(PointerButton::Primary) {
        return Vec::new();
    }
    // The button that ends a drag can come up in the same frame.
    let ended = usize::from(response.drag_stopped_by(PointerButton::Primary));
    response.ctx.input(|input| {
        input
            .events
            .iter()
            .filter_map(|event| match event {
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    ..
                } => Some(*pos),
                _ => None,
            })
            .skip(ended)
            .filter(|pos| response.interact_rect.contains(*pos))
            .collect()
    })
}

/// Count a click on `surface`. True for the second quick click on one place,
/// and only for that one, so that more clicks add nothing.
pub(super) fn second_click(ctx: &egui::Context, surface: egui::Id, pos: Pos2) -> bool {
    let now = repaint::click_time(ctx);
    repaint::await_second_click(ctx);
    let (delay, travel) = ctx.options(|options| {
        let input = &options.input_options;
        (input.max_double_click_delay, input.max_click_dist)
    });
    ctx.data_mut(|data| {
        let last = data.get_temp_mut_or::<LastClick>(
            egui::Id::new("last click"),
            (egui::Id::NULL, f64::NEG_INFINITY, pos, false),
        );
        let (on, at, place, counted) = *last;
        let again =
            on == surface && now - at <= delay + f64::EPSILON && place.distance(pos) <= travel;
        *last = (surface, now, pos, again);
        again && !counted
    })
}

/// Whether `response` was double-clicked in this frame, whatever was clicked
/// before.
pub(super) fn double_clicked(response: &egui::Response) -> bool {
    clicks_on(response)
        .into_iter()
        .any(|pos| second_click(&response.ctx, response.id, pos))
}
