// SPDX-License-Identifier: GPL-3.0-or-later
//! Which modifiers a key was pressed with.
//!
//! When a frame takes long, several key presses arrive in the next one
//! together, and `InputState::modifiers` holds only what is still down at the
//! end. A quick Ctrl+S then looks like a plain S. Each press knows its own
//! modifiers, and the presses are in order.

use super::*;
use egui::{Event, InputState, Key, Modifiers};

/// Whether `key` was pressed in this frame with modifiers that `accept` takes.
pub(super) fn pressed_with(
    input: &InputState,
    key: Key,
    accept: impl Fn(Modifiers) -> bool,
) -> bool {
    input.events.iter().any(|event| {
        matches!(
            event,
            Event::Key {
                key: pressed,
                pressed: true,
                modifiers,
                ..
            } if *pressed == key && accept(*modifiers)
        )
    })
}

/// Whether `key` went down in this frame. A held key that repeats does not
/// count.
pub(super) fn pressed_anew(input: &InputState, key: Key) -> bool {
    input.events.iter().any(|event| {
        matches!(
            event,
            Event::Key {
                key: pressed,
                pressed: true,
                repeat: false,
                ..
            } if *pressed == key
        )
    })
}

/// What one press asks for, as far as it can come in as two events.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Press {
    Copy { native: bool },
    Cut { native: bool },
    Paste { native: bool },
    Other(Key),
}

fn press_of(event: &Event) -> Option<Press> {
    match event {
        Event::Copy => Some(Press::Copy { native: true }),
        Event::Cut => Some(Press::Cut { native: true }),
        Event::Paste(_) => Some(Press::Paste { native: true }),
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => Some(match key {
            Key::C | Key::Copy if modifiers.command => Press::Copy { native: false },
            Key::X | Key::Cut if modifiers.command => Press::Cut { native: false },
            Key::V | Key::Paste if modifiers.command => Press::Paste { native: false },
            key => Press::Other(*key),
        }),
        _ => None,
    }
}

/// Whether `next` belongs to the press before it: a clipboard key that also
/// comes as a clipboard event, or a held key that repeats with the same
/// modifiers `with`.
fn same_press(before: Press, with: Option<Modifiers>, next: Press, event: &Event) -> bool {
    use Press::{Copy, Cut, Paste};
    match (before, next) {
        (Copy { native: a }, Copy { native: b })
        | (Cut { native: a }, Cut { native: b })
        | (Paste { native: a }, Paste { native: b })
            if a != b =>
        {
            true
        }
        _ => {
            before == next
                && matches!(event, Event::Key { repeat: true, modifiers, .. }
                    if with.is_none_or(|with| with == *modifiers))
        }
    }
}

/// Run `shortcuts` once for each key press of this frame, in their order. Each
/// run sees only its own press, with the modifiers and the other keys that were
/// down then. Without a press it runs once.
pub(super) fn each_key_press(ctx: &egui::Context, mut shortcuts: impl FnMut(&egui::Context)) {
    if !ctx.input(|input| input.events.iter().any(|event| press_of(event).is_some())) {
        shortcuts(ctx);
        return;
    }
    let (events, held, down) = ctx.input_mut(|input| {
        let events = std::mem::take(&mut input.events);
        (events, input.modifiers, input.keys_down.clone())
    });
    // The keys that were down before the first event.
    let mut now = down.clone();
    for event in events.iter().rev() {
        match event {
            Event::Key {
                key,
                pressed: true,
                repeat: false,
                ..
            } => {
                now.remove(key);
            }
            Event::Key {
                key,
                pressed: false,
                ..
            } => {
                now.insert(*key);
            }
            _ => {}
        }
    }
    let mut left = Vec::with_capacity(events.len());
    let mut events = events.into_iter().peekable();
    while events.peek().is_some() {
        let mut group = Vec::new();
        let mut current = None;
        let mut with = None;
        let mut modifiers = held;
        while let Some(event) = events.next_if(|event| match (current, press_of(event)) {
            (Some(before), Some(next)) => same_press(before, with, next, event),
            _ => true,
        }) {
            if let Some(press) = press_of(&event) {
                current = Some(press);
            }
            if let Event::Key {
                key,
                pressed,
                modifiers: these,
                ..
            } = &event
            {
                if *pressed {
                    with = Some(*these);
                    modifiers = *these;
                    now.insert(*key);
                } else {
                    now.remove(key);
                }
            }
            group.push(event);
        }
        ctx.input_mut(|input| {
            input.events = group;
            input.modifiers = modifiers;
            input.keys_down.clone_from(&now);
        });
        shortcuts(ctx);
        // What a shortcut consumed is gone for the rest of the frame too.
        ctx.input_mut(|input| left.append(&mut input.events));
    }
    ctx.input_mut(|input| {
        input.events = left;
        input.modifiers = held;
        input.keys_down = down;
    });
}

#[cfg(test)]
#[path = "studio_keys_tests.rs"]
mod keys_tests;
