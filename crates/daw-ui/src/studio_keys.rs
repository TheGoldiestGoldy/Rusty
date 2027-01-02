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

/// Who gets a key. What is in front gets it, and nothing behind it does. A text
/// field gets everything that is typed. A widget that was reached with Tab
/// keeps Space, Enter, Tab and the arrows, and one that was clicked only the
/// keys it has a use for. All others play and edit the song.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KeyOwner {
    /// A question, a menu or a window that keeps the keys from the song.
    Front,
    /// A text field, or a number box that is about to be one.
    Text,
    /// The widget that has the keyboard.
    Widget,
    Song,
}

/// The keys that a widget uses after a click.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum KeyUse {
    /// The list of the library.
    Library,
    Pads,
    /// The grip of a device.
    Grip,
    /// A knob that turns with the arrow keys.
    Knob,
}

/// The widget that has the keyboard, and how it got it. egui knows only the
/// widget.
#[derive(Clone, Copy, PartialEq)]
struct Focused {
    widget: egui::Id,
    /// The frame in which the shortcuts first saw it.
    since: u64,
    /// None when it was reached with Tab.
    clicked: Option<KeyUse>,
    arrows_used: bool,
}

/// What stays from one frame to the next.
#[derive(Clone, Copy, Default, PartialEq)]
struct KeyState {
    focused: Option<Focused>,
    /// Something was in front when this frame began. It keeps the keys to the
    /// end of the frame, also once its Escape has closed it.
    front: Option<u64>,
    menu_open: bool,
    /// The button that opened the menu with a key. The arrows lead from it
    /// into the menu.
    opener: Option<egui::Id>,
    /// The row of a menu that an arrow reached, and in which frame.
    walked_to: Option<(egui::Id, u64)>,
    /// Tab was pressed and the keyboard has not come to a control yet: whether
    /// with Shift, and what it went on from last.
    tabbing: Option<(bool, Option<egui::Id>)>,
    /// A text field had the keyboard when the last frame ended.
    typing: bool,
    /// The frame that began like that. Its Escape leaves the field.
    began_typing: Option<u64>,
}

impl KeyState {
    fn id() -> egui::Id {
        egui::Id::new("who gets a key")
    }

    fn load(ctx: &egui::Context) -> Self {
        ctx.data(|data| data.get_temp(Self::id()))
            .unwrap_or_default()
    }

    fn save(self, ctx: &egui::Context) {
        ctx.data_mut(|data| data.insert_temp(Self::id(), self));
    }
}

fn focused(ctx: &egui::Context) -> Option<Focused> {
    let widget = ctx.memory(|memory| memory.focused())?;
    let known = KeyState::load(ctx).focused;
    Some(
        known
            .filter(|focused| focused.widget == widget)
            .unwrap_or(Focused {
                widget,
                since: ctx.cumulative_frame_nr(),
                clicked: None,
                arrows_used: false,
            }),
    )
}

/// Give the keyboard to a widget that was clicked. egui also reports Space and
/// Enter on a widget as a click: then it stays as it was.
pub(super) fn focus_by_click(ctx: &egui::Context, widget: egui::Id, uses: KeyUse) {
    ctx.memory_mut(|memory| memory.request_focus(widget));
    if ctx.input(|input| input.pointer.any_down() || input.pointer.any_released()) {
        let mut state = KeyState::load(ctx);
        state.focused = Some(Focused {
            widget,
            since: ctx.cumulative_frame_nr(),
            clicked: Some(uses),
            arrows_used: false,
        });
        state.save(ctx);
    }
}

const ARROWS: [Key; 4] = [
    Key::ArrowLeft,
    Key::ArrowRight,
    Key::ArrowUp,
    Key::ArrowDown,
];
const JUMPS: [Key; 4] = [Key::Home, Key::End, Key::PageUp, Key::PageDown];

/// Whether the widget lies in a panel or in a window that stands beside the
/// edit, and not in what is in front of them.
fn lies_behind(ctx: &egui::Context, widget: egui::Id) -> bool {
    place_of(ctx, widget).is_none_or(|rect| {
        let window = window_of(ctx, rect.layer_id);
        window.order == egui::Order::Background || stands_beside_the_edit(window.id)
    })
}

/// Where a widget was drawn last.
fn place_of(ctx: &egui::Context, widget: egui::Id) -> Option<egui::WidgetRect> {
    ctx.viewport(|view| view.prev_pass.widgets.get(widget).copied())
}

fn lies_in_a_menu(ctx: &egui::Context, widget: egui::Id) -> bool {
    place_of(ctx, widget).is_some_and(|rect| rect.layer_id.order == egui::Order::Foreground)
}

/// Whether it is the ground of a menu or a window. It takes clicks, so Tab
/// comes to it too, but it is no control. egui names it so.
fn is_ground(widget: &egui::WidgetRect) -> bool {
    widget.id == widget.layer_id.id.with("move")
}

/// The widest that a scroll bar is. egui gives it the keyboard like a button,
/// and nothing shows it there.
fn scroll_bar_width(ctx: &egui::Context) -> f32 {
    ctx.style().spacing.scroll.bar_width + 2.0
}

fn is_scroll_bar(widget: &egui::WidgetRect, thin: f32) -> bool {
    widget.sense.senses_drag() && widget.rect.width().min(widget.rect.height()) <= thin
}

/// Whether egui gives it the keyboard although nothing shows it there: the
/// ground, an edge of a window, a scroll area or a scroll bar.
fn is_no_control(ctx: &egui::Context, widget: &egui::WidgetRect) -> bool {
    is_ground(widget)
        || !widget.sense.senses_click()
        || is_scroll_bar(widget, scroll_bar_width(ctx))
}

/// In a window or a menu Tab stops only where something is lit: from anything
/// else it goes on, in the frame after egui has put the keyboard there.
fn walk_on(ctx: &egui::Context, state: &mut KeyState) {
    let pressed = ctx.input(|input| input.key_pressed(Key::Tab).then_some(input.modifiers.shift));
    if pressed.is_some() {
        // egui moves the keyboard while this frame is drawn.
        state.tabbing = pressed.map(|back| (back, None));
        return;
    }
    let Some((back, left)) = state.tabbing else {
        return;
    };
    let place = ctx
        .memory(|memory| memory.focused())
        .and_then(|widget| place_of(ctx, widget));
    // Once for each widget: where egui finds no further one, it stays.
    if let Some(place) = place.filter(|place| {
        left != Some(place.id)
            && place.layer_id.order != egui::Order::Background
            && is_no_control(ctx, place)
    }) {
        state.tabbing = Some((back, Some(place.id)));
        let direction = if back {
            egui::FocusDirection::Previous
        } else {
            egui::FocusDirection::Next
        };
        ctx.memory_mut(|memory| memory.move_focus(direction));
        ctx.request_repaint();
    } else {
        state.tabbing = None;
    }
}

/// The row of an open menu that an arrow leads to from `from`, a row or the
/// button that opened the menu. egui would take the nearest widget on the
/// screen, which can lie behind the menu or be a row that is scrolled away.
fn next_row(ctx: &egui::Context, from: egui::Id, key: Key) -> Option<egui::WidgetRect> {
    let start = place_of(ctx, from)?;
    let preview = egui::Id::new("factory_preview_overlay");
    let thin = scroll_bar_width(ctx);
    let rows: Vec<egui::WidgetRect> = ctx.viewport(|view| {
        let menus = view
            .prev_pass
            .widgets
            .layers()
            .filter(|(layer, _)| layer.order == egui::Order::Foreground && layer.id != preview);
        menus
            .flat_map(|(_, rects)| rects.iter())
            .filter(|rect| {
                rect.id != from
                    && !is_ground(rect)
                    && rect.enabled
                    && rect.sense.is_focusable()
                    && rect.sense.senses_click()
                    && !is_scroll_bar(rect, thin)
            })
            .copied()
            .collect()
    });
    let middle = |row: &egui::WidgetRect| row.rect.center().y;
    if !lies_in_a_menu(ctx, from) {
        // From the button, up is the last row and every other way the first.
        return match key {
            Key::ArrowUp => rows
                .into_iter()
                .max_by(|a, b| middle(a).total_cmp(&middle(b))),
            _ => rows
                .into_iter()
                .min_by(|a, b| middle(a).total_cmp(&middle(b))),
        };
    }
    let sideways = matches!(key, Key::ArrowLeft | Key::ArrowRight);
    let sign = if matches!(key, Key::ArrowLeft | Key::ArrowUp) {
        -1.0
    } else {
        1.0
    };
    let distance = |row: &egui::WidgetRect| {
        let way = row.rect.center() - start.rect.center();
        let (along, across) = if sideways {
            (way.x, way.y)
        } else {
            (way.y, way.x)
        };
        let along = along * sign;
        // Up and down stay in this menu, and sideways can lead into the next.
        let there = along > 1.0 && (sideways || row.layer_id == start.layer_id);
        there.then_some(along + across.abs())
    };
    rows.into_iter()
        .filter_map(|row| Some((distance(&row)?, row)))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, row)| row)
}

/// The row of the menu `menu` that an arrow has just reached, if it is scrolled
/// out of view.
pub(super) fn row_out_of_view(ctx: &egui::Context, menu: egui::LayerId) -> Option<Rect> {
    let (row, frame) = KeyState::load(ctx).walked_to?;
    let place = place_of(ctx, row)
        .filter(|place| frame == ctx.cumulative_frame_nr() && place.layer_id == menu)?;
    (!place.interact_rect.contains_rect(place.rect)).then_some(place.rect)
}

impl Studio {
    /// Who gets `key`, pressed with the modifiers `with`.
    pub(super) fn key_owner(&self, ctx: &egui::Context, key: Key, with: Modifiers) -> KeyOwner {
        let focused = focused(ctx);
        let fresh = focused.is_some_and(|focused| {
            focused.clicked.is_none()
                && focused.since == ctx.cumulative_frame_nr()
                && focused.widget != library_keyboard_id()
        });
        if fresh || text_field_has_keyboard(ctx) {
            // A number box is no text field before it is drawn.
            KeyOwner::Text
        } else if self.something_in_front(ctx) {
            // One key always stops the sound, whatever is open.
            if key == Key::Space && self.playing && !self.tab_is_in_front(ctx) {
                KeyOwner::Song
            } else {
                KeyOwner::Front
            }
        } else if focused.is_some_and(|focused| self.widget_uses(ctx, focused, key, with)) {
            KeyOwner::Widget
        } else {
            KeyOwner::Song
        }
    }

    /// `key_owner` with the modifiers that are down now.
    pub(super) fn song_gets(&self, ctx: &egui::Context, key: Key) -> bool {
        let with = ctx.input(|input| input.modifiers);
        self.key_owner(ctx, key, with) == KeyOwner::Song
    }

    /// Whether no key at all is for the song or for a widget in the panels: he
    /// types, or something is in front.
    pub(super) fn keys_taken(&self, ctx: &egui::Context) -> bool {
        // No widget uses this key.
        matches!(
            self.key_owner(ctx, Key::F35, Modifiers::NONE),
            KeyOwner::Front | KeyOwner::Text
        )
    }

    /// Whether a question, a menu, a dialog or Settings is open. Some count
    /// from the key that opens them, before egui draws them.
    pub(super) fn something_in_front(&self, ctx: &egui::Context) -> bool {
        KeyState::load(ctx).front == Some(ctx.cumulative_frame_nr()) || self.opens_in_front(ctx)
    }

    /// Whether he walked with Tab to a control of what is in front, or to the
    /// button that opened the menu.
    fn tab_is_in_front(&self, ctx: &egui::Context) -> bool {
        let Some(widget) = focused(ctx).filter(|focused| focused.clicked.is_none()) else {
            return false;
        };
        let widget = widget.widget;
        let control = !lies_behind(ctx, widget)
            && !place_of(ctx, widget).is_some_and(|place| is_no_control(ctx, &place));
        control || KeyState::load(ctx).opener == Some(widget)
    }

    /// Space for the song. The widget that was clicked last does not get it too.
    pub(super) fn play_or_stop_key(&mut self, ctx: &egui::Context) {
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                !matches!(
                    event,
                    Event::Key {
                        key: Key::Space,
                        pressed: true,
                        ..
                    }
                )
            });
        });
        if self.playing {
            self.stop_playback();
        } else {
            self.start_playback();
        }
    }

    fn opens_in_front(&self, ctx: &egui::Context) -> bool {
        self.window_keeps_keys(ctx)
            || self.asks_about_unsaved_work()
            || self.piano_tool_dialog.is_some()
            || self.settings.open
            || self.marker_rename.is_some()
            || self.track_rename.is_some()
            || self.file_window.is_some()
    }

    fn widget_uses(
        &self,
        ctx: &egui::Context,
        focused: Focused,
        key: Key,
        with: Modifiers,
    ) -> bool {
        let arrow = ARROWS.contains(&key) && !with.command;
        let jump = JUMPS.contains(&key) && !with.command;
        let Some(uses) = focused.clicked else {
            // Delete: it stands on one thing, and something else is selected.
            return arrow
                || jump
                || matches!(
                    key,
                    Key::Space | Key::Enter | Key::Tab | Key::Delete | Key::Backspace
                );
        };
        if key == Key::Tab {
            return focused.arrows_used;
        }
        match uses {
            KeyUse::Library => match key {
                Key::Enter => !with.command,
                Key::Space => {
                    !self.playing && (focused.arrows_used || self.space_means_library(ctx))
                }
                // He looks at the lit row. The selected clip may be out of view.
                Key::Delete | Key::Backspace => true,
                _ => arrow,
            },
            KeyUse::Pads => with.is_none() && !self.computer_keyboard && pad_plays_with(key),
            KeyUse::Grip => arrow,
            KeyUse::Knob => arrow || jump,
        }
    }

    /// Before the shortcuts of this frame: what has the keyboard, and is
    /// something in front? Needed in every frame, or a button that was reached
    /// long ago would count as new at its first key.
    pub(super) fn begin_keys(&self, ctx: &egui::Context) {
        let before = KeyState::load(ctx);
        let mut state = before;
        let frame = ctx.cumulative_frame_nr();
        let menu_open = egui::Popup::is_any_open(ctx);
        state.began_typing = std::mem::take(&mut state.typing).then_some(frame);
        state.focused = focused(ctx);
        if let Some(widget) = state.focused
            && widget.clicked.is_none()
            && widget.since < frame
            && ctx.input(|input| input.pointer.any_pressed())
            && !text_field_has_keyboard(ctx)
        {
            // The mouse goes on where Tab was. Or Space would press the button
            // again instead of playing the song.
            ctx.memory_mut(|memory| memory.surrender_focus(widget.widget));
            state.focused = None;
        }
        if !menu_open {
            state.opener = None;
            state.walked_to = None;
        } else if !state.menu_open {
            let by_key = state.focused.filter(|focused| focused.clicked.is_none());
            state.opener = by_key.map(|focused| focused.widget);
        }
        state.menu_open = menu_open;
        state.front = self.opens_in_front(ctx).then_some(frame);
        walk_on(ctx, &mut state);
        if state != before {
            state.save(ctx);
        }
    }

    /// After everything was drawn. egui takes the keyboard from a text field at
    /// its Escape before the next frame begins.
    pub(super) fn end_keys(&self, ctx: &egui::Context) {
        let mut state = KeyState::load(ctx);
        let fresh = focused(ctx).is_some_and(|focused| {
            focused.clicked.is_none() && focused.since == ctx.cumulative_frame_nr()
        });
        let typing = fresh || text_field_has_keyboard(ctx);
        if typing != state.typing {
            state.typing = typing;
            state.save(ctx);
        }
    }

    /// Whether Escape was pressed and is free: it did not close something in
    /// front or leave a text field. Only then may it act on what lies behind.
    pub(super) fn escape_is_free(&self, ctx: &egui::Context) -> bool {
        ctx.input(|input| input.key_pressed(Key::Escape))
            && KeyState::load(ctx).began_typing != Some(ctx.cumulative_frame_nr())
            && !self.something_in_front(ctx)
    }

    /// For one press, before the shortcuts look at it: an arrow that is for the
    /// song must not take the keyboard to the next widget.
    pub(super) fn settle_arrows(&self, ctx: &egui::Context) {
        let (pressed, with) = ctx.input(|input| {
            let mut keys = ARROWS.iter().chain(&JUMPS).copied();
            let pressed = keys.rfind(|key| input.key_pressed(*key));
            (pressed, input.modifiers)
        });
        let Some(key) = pressed else { return };
        match self.key_owner(ctx, key, with) {
            KeyOwner::Song if ARROWS.contains(&key) => {
                ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
            }
            KeyOwner::Widget => {
                let mut state = KeyState::load(ctx);
                if let Some(focused) = &mut state.focused {
                    focused.arrows_used = true;
                    if focused.widget == library_keyboard_id() {
                        // The list moves its own light.
                        ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                    }
                }
                state.save(ctx);
            }
            KeyOwner::Front if ARROWS.contains(&key) && egui::Popup::is_any_open(ctx) => {
                self.walk_in_the_menu(ctx, key);
            }
            // A number box in a menu is a text field while it has the keyboard.
            // Up and Down lead on from it all the same.
            KeyOwner::Text if matches!(key, Key::ArrowUp | Key::ArrowDown) => {
                let field = ctx.memory(|memory| memory.focused());
                if field.is_some_and(|field| lies_in_a_menu(ctx, field)) {
                    self.walk_in_the_menu(ctx, key);
                }
            }
            _ => {}
        }
    }

    fn walk_in_the_menu(&self, ctx: &egui::Context, key: Key) {
        let mut state = KeyState::load(ctx);
        // Enter leaves a number box and the keyboard with it. The walk goes on
        // from there.
        let from = ctx.memory(|memory| memory.focused()).or_else(|| {
            let (row, _) = state.walked_to?;
            lies_in_a_menu(ctx, row).then_some(row)
        });
        let Some(from) = from else {
            return;
        };
        let row = lies_in_a_menu(ctx, from);
        // A slider in a menu turns with the arrows along it.
        let turns = place_of(ctx, from).is_some_and(|rect| rect.sense.senses_drag())
            && matches!(key, Key::ArrowLeft | Key::ArrowRight);
        if !row && state.opener != Some(from) || row && turns {
            return;
        }
        ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
        // The arrow is spent on the walk: a number box would count with it,
        // also one that it has only just reached.
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                !matches!(event, egui::Event::Key { key: pressed, pressed: true, .. } if *pressed == key)
            });
        });
        if let Some(next) = next_row(ctx, from, key) {
            ctx.memory_mut(|memory| memory.request_focus(next.id));
            let frame = ctx.cumulative_frame_nr();
            // Known, not new: the next arrow can come in this frame or the
            // next one, and a new widget counts as a text field.
            state.focused = Some(Focused {
                widget: next.id,
                since: frame.saturating_sub(1),
                clicked: None,
                arrows_used: true,
            });
            state.walked_to = Some((next.id, frame));
            state.save(ctx);
        }
    }

    /// After the shortcuts and before anything is drawn: egui presses the
    /// widget that has the keyboard on Space and Enter, and a knob reads its
    /// arrows itself. Behind a question or a window it must let go. Tab may
    /// still walk to the window.
    pub(super) fn let_go_behind_a_window(&self, ctx: &egui::Context, key_pressed: bool) {
        if !key_pressed || !self.something_in_front(ctx) || text_field_has_keyboard(ctx) {
            return;
        }
        let widget = ctx.memory(|memory| memory.focused());
        let behind = widget.is_none_or(|widget| {
            KeyState::load(ctx).opener != Some(widget) && lies_behind(ctx, widget)
        });
        if !behind {
            return;
        }
        // Tab and Space in one slow frame: Space would press what Tab reaches
        // in this frame, and that can lie behind the window.
        ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
        if let Some(widget) = widget {
            ctx.memory_mut(|memory| memory.surrender_focus(widget));
        }
    }
}

/// The field of a window that asks for a name. It has the keyboard from the
/// frame in which the window opens, with the old name selected, or the first
/// letters and Space would go to the song. Tab can leave it. Returns whether
/// Enter confirms the name.
/// `window` is a name for the window that asks: each has its own field, or two
/// that are open at once would both take what he types.
pub(super) fn name_field(
    ui: &mut egui::Ui,
    window: &str,
    name: &mut String,
    hint: &str,
    width: f32,
) -> bool {
    let id = name_field_id(window);
    let frame = ui.ctx().cumulative_frame_nr();
    let mut field = egui::TextEdit::singleline(name)
        .id(id)
        .text_color(EG_BONE)
        .hint_text(hint)
        .desired_width(width)
        .show(ui);
    // The frame in which it was drawn last, when it has had the keyboard.
    let before = ui.ctx().data(|data| data.get_temp::<u64>(id));
    let enter =
        field.response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
    let empty = name.trim().is_empty();
    let had = before.is_some_and(|before| before + 1 >= frame) && !(enter && empty);
    if had || field.response.has_focus() {
        ui.ctx().data_mut(|data| data.insert_temp(id, frame));
    } else {
        field.response.request_focus();
        let all = egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(name.chars().count()),
        );
        field.state.cursor.set_char_range(Some(all));
        // Ctrl+Z must not bring back what was typed the last time.
        field.state.clear_undoer();
        field.state.store(ui.ctx(), id);
    }
    enter && !empty
}

fn name_field_id(window: &str) -> egui::Id {
    egui::Id::new(("the name a window asks for", window))
}

/// The name was refused and the window stays: back to the field.
pub(super) fn ask_for_the_name_again(ctx: &egui::Context, window: &str) {
    ctx.data_mut(|data| data.remove::<u64>(name_field_id(window)));
}

/// Whether the widget with the keyboard was reached with Tab.
pub(super) fn reached_with_tab(ctx: &egui::Context) -> bool {
    focused(ctx).is_some_and(|focused| focused.clicked.is_none())
}

/// Whether the keyboard is in the window or menu in front.
pub(super) fn keyboard_is_in_front(ctx: &egui::Context) -> bool {
    focused(ctx).is_some_and(|focused| !lies_behind(ctx, focused.widget))
}

/// Whether a key other than Tab went down in this frame.
pub(super) fn any_key_but_tab(ctx: &egui::Context) -> bool {
    ctx.input(|input| {
        input
            .events
            .iter()
            .any(|event| matches!(event, Event::Key { key, pressed: true, .. } if *key != Key::Tab))
    })
}

#[cfg(test)]
#[path = "studio_keys_tests.rs"]
mod keys_tests;
