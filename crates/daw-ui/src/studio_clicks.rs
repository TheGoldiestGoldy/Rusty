// SPDX-License-Identifier: GPL-3.0-or-later
//! What a click and a double-click are on the surfaces that make things.
//!
//! egui counts clicks for the whole window, keeps one click of a frame and
//! gives it to the widget under the newest place of the pointer. It also calls
//! a press that moved more than a few points a drag. A fast hand leaves for the
//! next note while the button of its second click is still down. So Rusty reads
//! the presses itself: each on the widget where it went down, in order.

use super::*;
use egui::{Event, PointerButton};

/// The button of a second click may come up this long after it went down, and
/// the click counts wherever the hand has gone by then.
const LET_GO: f64 = 0.2;

/// A press of the left button that counts as a click.
#[derive(Clone, Copy)]
pub(super) struct Click {
    /// Where the button went down, in the coordinates of the widget.
    pub(super) at: Pos2,
    /// The second quick click on one place, and only that one, so that more
    /// clicks add nothing.
    pub(super) second: bool,
}

#[derive(Clone, Copy)]
struct Press {
    on: egui::Id,
    at: Pos2,
    /// Where it went down in the window.
    origin: Pos2,
    when: f64,
    /// When the button came up again.
    released: f64,
    /// Too far for egui, and for a first click of ours, to be a click.
    moved: bool,
    /// Soon after a click on this place. After the release: a further click of
    /// that run.
    follows: bool,
    /// A second press that can still end as a click however far it went.
    waiting: bool,
}

#[derive(Clone, Default)]
struct Presses {
    frame: Option<u64>,
    held: Option<Press>,
    /// The press of the last click.
    last: Option<Press>,
    /// The clicks of this frame.
    clicks: Vec<(egui::Id, Click)>,
    /// The held press stopped waiting in this frame.
    gave_up: bool,
}

fn presses_id() -> egui::Id {
    egui::Id::new("studio-presses")
}

fn presses<T>(ctx: &egui::Context, read: impl FnOnce(&mut Presses) -> T) -> T {
    ctx.data_mut(|data| read(data.get_temp_mut_or_default(presses_id())))
}

/// Read the presses and releases of this frame, once. Call it before anything
/// asks, so that no press goes by while its surface is not drawn.
pub(super) fn read_clicks(ctx: &egui::Context) {
    let frame = ctx.cumulative_pass_nr();
    let Some(mut state) = presses(ctx, |state| {
        (state.frame != Some(frame)).then(|| std::mem::take(state))
    }) else {
        return;
    };
    state.frame = Some(frame);
    state.clicks.clear();
    state.gave_up = false;
    let (now, events) = ctx.input(|input| {
        let events: Vec<_> = input
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    Event::PointerMoved(_)
                        | Event::PointerButton {
                            button: PointerButton::Primary,
                            ..
                        }
                )
            })
            .cloned()
            .collect();
        (input.time, events)
    });
    if !events.is_empty() || state.held.is_some() {
        let (travel, delay, longest) = ctx.options(|options| {
            let input = &options.input_options;
            (
                input.max_click_dist,
                input.max_double_click_delay,
                input.max_click_duration,
            )
        });
        let late = repaint::late(ctx);
        let window = delay + f64::EPSILON;
        for event in events {
            match event {
                Event::PointerMoved(pos) => {
                    if let Some(press) = &mut state.held {
                        press.moved |= press.origin.distance(pos) > travel;
                    }
                }
                Event::PointerButton {
                    pos, pressed: true, ..
                } => {
                    state.held = widget_at(ctx, pos).map(|(on, at)| {
                        let last = state.last.filter(|last| {
                            last.on == on
                                && last.at.distance(at) <= travel
                                && repaint::second_click_in_time(ctx, last.released + window)
                        });
                        Press {
                            on,
                            at,
                            origin: pos,
                            when: now,
                            released: now,
                            moved: false,
                            follows: last.is_some(),
                            waiting: last.is_some_and(|last| !last.follows),
                        }
                    });
                }
                Event::PointerButton { pressed: false, .. } => {
                    let Some(mut press) = state.held.take() else {
                        continue;
                    };
                    // A hand that has left has said all: the press was in time.
                    // One that holds still can take too long after all.
                    let last = state.last.filter(|last| {
                        press.follows
                            && (press.moved
                                || repaint::second_click_in_time(ctx, last.released + window))
                    });
                    let second = last.is_some_and(|last| !last.follows);
                    let down = now - press.when;
                    let quick = second && down <= LET_GO + late;
                    let still = !press.moved && down <= longest;
                    press.follows = last.is_some();
                    press.released = now;
                    state.last = (quick || still).then_some(press);
                    if state.last.is_some() {
                        let click = Click {
                            at: press.at,
                            second,
                        };
                        state.clicks.push((press.on, click));
                        repaint::note_click(ctx);
                    }
                }
                _ => {}
            }
        }
        if let Some(press) = state.held.as_mut().filter(|press| press.waiting) {
            let left = press.when + LET_GO + late - now;
            if left < 0.0 {
                press.waiting = false;
                state.gave_up = true;
            } else {
                // A hand that holds still sends nothing: look again.
                repaint::after(ctx, Duration::from_secs_f64(left + 0.001));
            }
        }
    }
    presses(ctx, |kept| *kept = state);
}

/// The widget that a press at `pos` is for, and the place in its coordinates:
/// egui's rule for a press right on a widget, for each press by itself. But a
/// help bubble has nothing to click and comes up by itself, also just where the
/// next note goes, so a press goes through it.
fn widget_at(ctx: &egui::Context, pos: Pos2) -> Option<(egui::Id, Pos2)> {
    let mut layer = ctx
        .layer_id_at(pos)
        .unwrap_or_else(egui::LayerId::background);
    if layer.order == egui::Order::Tooltip {
        layer = layer_under_the_bubbles(ctx, pos);
    }
    let at = in_layer(ctx, layer, pos);
    ctx.viewport(|viewport| {
        viewport
            .prev_pass
            .widgets
            .get_layer(layer)
            .filter(|widget| {
                widget.enabled
                    && (widget.sense.senses_click() || widget.sense.senses_drag())
                    && widget.interact_rect.contains(at)
            })
            .last()
            .map(|widget| (widget.id, at))
    })
}

fn in_layer(ctx: &egui::Context, layer: egui::LayerId, pos: Pos2) -> Pos2 {
    ctx.layer_transform_from_global(layer)
        .map_or(pos, |transform| transform * pos)
}

/// The front layer at `pos` that is no bubble. The panels, the ground of all
/// others, are not among the areas.
fn layer_under_the_bubbles(ctx: &egui::Context, pos: Pos2) -> egui::LayerId {
    let areas: Vec<_> = ctx.memory(|memory| {
        let solid = memory
            .layer_ids()
            .filter(|layer| layer.order != egui::Order::Tooltip);
        solid.collect()
    });
    let there = |layer: &egui::LayerId| {
        let at = in_layer(ctx, *layer, pos);
        ctx.viewport(|viewport| {
            let mut widgets = viewport.prev_pass.widgets.get_layer(*layer);
            widgets.any(|widget| widget.interact_rect.contains(at))
        })
    };
    let front = areas.into_iter().rev().find(there);
    front.unwrap_or_else(egui::LayerId::background)
}

/// The clicks that went down on `response` and ended in this frame, also when
/// the mouse is elsewhere by now. A click with the keyboard has no place and is
/// not in here.
pub(super) fn clicks_on(response: &egui::Response) -> Vec<Click> {
    let ctx = &response.ctx;
    read_clicks(ctx);
    let clicks: Vec<Click> = presses(ctx, |state| {
        let on_it = state.clicks.iter().filter(|(on, _)| *on == response.id);
        on_it.map(|&(_, click)| click).collect()
    });
    if clicks.iter().any(|click| !click.second) {
        repaint::await_second_click(ctx);
    }
    clicks
}

/// Whether `response` was double-clicked in this frame, whatever was clicked
/// before.
pub(super) fn double_clicked(response: &egui::Response) -> bool {
    clicks_on(response).iter().any(|click| click.second)
}

/// Whether a drag on `response` starts in this frame. A second press is no drag
/// while it can still end as a click. Held longer, the drag starts then, and
/// egui says `drag_started` only once.
pub(super) fn drag_begins(response: &egui::Response) -> bool {
    read_clicks(&response.ctx);
    let (waiting, gave_up) = presses(&response.ctx, |state| {
        (state.held.is_some_and(|press| press.waiting), state.gave_up)
    });
    !waiting && (response.drag_started() || gave_up && response.dragged())
}

/// Whether a second press that can still end as a click went down elsewhere.
/// egui gives a press to what the mouse has reached by the end of the frame, and
/// that must not be dragged.
pub(super) fn second_press_elsewhere(response: &egui::Response) -> bool {
    read_clicks(&response.ctx);
    presses(&response.ctx, |state| {
        state
            .held
            .is_some_and(|press| press.waiting && press.on != response.id)
    })
}
