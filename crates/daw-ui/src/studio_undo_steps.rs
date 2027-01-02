// SPDX-License-Identifier: GPL-3.0-or-later
// When an undo step stays open from one frame to the next.
//
// The history closes the open step at the end of every frame in which nothing
// is held. Held are the mouse button, a live TAP burst, a LATCH write, a text
// field or number box while it is typed in, and a turn made with the arrow
// keys. Any other widget may keep the keyboard, as a clicked drum pad does:
// that holds nothing, or every later edit would join one step.
//
// egui leaves a text field only on a click elsewhere, not on a drag. Here a
// press elsewhere leaves it, so that a knob turned after typing is a step of
// its own and Ctrl+Z belongs to the song again. Keys that come in the same
// frame as the press were meant for the field: then it is left one frame later.

use super::*;
use egui::{Event, Key};

/// A pause this long after the last arrow key ends the turn. Shorter than two
/// deliberate moves, longer than the gaps of quick presses.
const KEY_TURN_PAUSE: f64 = 0.5;

/// The keys that turn a focused knob or fader.
const TURN_KEYS: [Key; 8] = [
    Key::ArrowUp,
    Key::ArrowDown,
    Key::ArrowLeft,
    Key::ArrowRight,
    Key::PageUp,
    Key::PageDown,
    Key::Home,
    Key::End,
];

/// What the keyboard holds open since the last frame.
#[derive(Default)]
pub(super) struct KeyboardHold {
    /// The text field that was typed in. During a frame: what had the keyboard
    /// when it began.
    field: Option<egui::Id>,
    /// A field that was pressed away while it still had keys to read.
    leaving: Option<egui::Id>,
    /// A field loses the keyboard in this frame.
    left: bool,
    /// The widget that the arrow keys turn, and when they last did.
    turn: Option<(egui::Id, f64)>,
}

impl Studio {
    /// Before anything in this frame edits the song: close the step of a typed
    /// text or a turn with the keys that ends here, so that the next edit
    /// starts its own.
    pub(super) fn close_finished_undo_step(&mut self, ctx: &egui::Context) {
        let focused = ctx.memory(|memory| memory.focused());
        let typing = focused.filter(|_| text_field_has_keyboard(ctx));
        let (pressed, typed) = ctx.input(|input| {
            let typed = input.events.iter().any(|event| {
                matches!(
                    event,
                    Event::Text(_)
                        | Event::Key { pressed: true, .. }
                        | Event::Ime(_)
                        | Event::Cut
                        | Event::Paste(_)
                )
            });
            (input.pointer.any_pressed(), typed)
        });
        // egui says what lies under the pointer, whatever the zoom of a layer.
        let outside = pressed
            && typing.is_some_and(|field| {
                !ctx.viewport(|view| view.interact_widgets.contains_pointer.contains(&field))
            });

        let hold = &mut self.history.keyboard_hold;
        let late = hold.leaving.take();
        if outside && typed && late.is_none() {
            hold.leaving = typing;
        }
        let leaves = typing.filter(|_| outside && !typed || late == typing);
        if let Some(field) = leaves {
            ctx.memory_mut(|memory| memory.surrender_focus(field));
        }
        // Shift+Tab moves the keyboard between two frames.
        let field_ended =
            late.is_some() || leaves.is_some() || hold.field.is_some() && hold.field != typing;
        hold.left = field_ended || hold.leaving.is_some();
        // A box that Shift+Tab has just reached is no text field before it is
        // drawn, and can get its first digit in this frame.
        hold.field = focused.filter(|_| leaves.is_none());

        let widget = focused.filter(|_| typing.is_none());
        let old = hold.turn.take();
        // An arrow that moves a clip is no turn, whatever was clicked before.
        let pressed = ctx.input(|input| TURN_KEYS.map(|key| input.key_pressed(key)));
        let for_widget: [bool; TURN_KEYS.len()] =
            std::array::from_fn(|at| pressed[at] && !self.song_gets(ctx, TURN_KEYS[at]));
        let hold = &mut self.history.keyboard_hold;
        let (mut turned, mut anew, mut other) = (false, false, false);
        let (now, held, dragging) = ctx.input(|input| {
            for event in &input.events {
                match event {
                    Event::Key {
                        key,
                        pressed: true,
                        repeat,
                        ..
                    } if TURN_KEYS
                        .iter()
                        .zip(for_widget)
                        .any(|(turn, for_widget)| turn == key && for_widget) =>
                    {
                        turned = true;
                        anew |= !repeat;
                    }
                    Event::Key { pressed: true, .. }
                    | Event::PointerButton { pressed: true, .. }
                    | Event::MouseWheel { .. }
                    | Event::Cut
                    | Event::Paste(_) => other = true,
                    _ => {}
                }
            }
            (
                input.time,
                TURN_KEYS.iter().any(|key| input.key_down(*key)),
                input.pointer.any_down() && !input.pointer.any_pressed(),
            )
        });
        let goes_on = old.filter(|(turning, last)| {
            Some(*turning) == widget && !other && (now - last < KEY_TURN_PAUSE || held && !anew)
        });
        hold.turn = match widget {
            Some(widget) if !other && (turned || goes_on.is_some() && held) => Some((widget, now)),
            _ => goes_on,
        };
        let turn_ended = old.is_some() && goes_on.is_none() && !dragging;

        if (field_ended || turn_ended)
            && self.history.pending.is_some()
            && !self.undo_burst_holds(Instant::now())
        {
            let selection = self.editor_selection();
            self.history.observe(&mut self.project, selection, false);
        }
    }

    /// After everything in this frame: whether the open undo step goes on.
    pub(super) fn undo_step_stays_open(&mut self, ctx: &egui::Context, now: Instant) -> bool {
        let field = ctx
            .memory(|memory| memory.focused())
            .filter(|_| text_field_has_keyboard(ctx));
        let pointer_down = ctx.input(|input| input.pointer.any_down());
        let hold = &mut self.history.keyboard_hold;
        let same_field = field.is_some() && field == hold.field;
        hold.field = field;
        let turning = hold.turn.is_some();
        if turning && self.history.pending.is_some() {
            // The step closes without further input.
            repaint::after(ctx, Duration::from_secs_f64(KEY_TURN_PAUSE + 0.02));
        }
        pointer_down || same_field || turning || self.undo_burst_holds(now)
    }

    /// Some number boxes store their number only when they lose the keyboard.
    /// The press or the Tab that takes it may begin the next edit, so the number
    /// is closed as a step of its own at once.
    pub(super) fn close_left_number(&mut self) {
        if self.history.keyboard_hold.left {
            self.close_undo_step();
        }
    }

    /// What was edited up to here is a step of its own. A live TAP burst or a
    /// LATCH write goes on.
    pub(super) fn close_undo_step(&mut self) {
        if !self.undo_burst_holds(Instant::now()) {
            // As at the end of the frame. Later it would be a step of its own.
            self.project.keep_returns_last();
            let selection = self.editor_selection();
            self.history.observe(&mut self.project, selection, false);
        }
    }

    /// An import is a step of its own, even while a text field or the next
    /// press of the button holds the step open.
    pub(super) fn as_own_undo_step(&mut self, edit: impl FnOnce(&mut Self)) {
        self.close_undo_step();
        edit(self);
        self.close_undo_step();
    }

    /// A live TAP burst or a LATCH write, each one step.
    fn undo_burst_holds(&self, now: Instant) -> bool {
        self.tap.burst_active(now)
            || self
                .automation_gesture
                .as_ref()
                .is_some_and(|gesture| gesture.latch_holding)
    }
}

#[cfg(test)]
#[path = "studio_undo_steps_tests.rs"]
mod undo_steps_tests;
