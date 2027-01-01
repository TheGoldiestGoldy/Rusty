// SPDX-License-Identifier: GPL-3.0-or-later
// Questions before a delete, and the ways to stop them. Rusty asks before it
// removes a channel, by key or by menu, and before a clip's menu deletes the
// clip. The questions stop for one session with the tick box in a question,
// or for good from the EDIT menu and from SETTINGS > GENERAL. Everything they
// cover comes back with undo. Clips, notes, points and devices deleted with a
// key never asked. Questions about files on disk are not covered and stay.

use super::*;

/// Preference file. `off` stops the questions for good.
const PREF: &str = "delete-warnings";
pub(super) const NO_MORE_QUESTIONS: &str = " no more delete questions until rusty closes.";
const HELP: &str = "ask before a channel is removed and before a menu deletes a clip. off deletes at once. ctrl+z brings back what was deleted.";

/// Whether Rusty asks before it removes a channel or a clip from its menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DeleteWarnings {
    /// The saved choice.
    saved: bool,
    /// Ticked in a question: no more questions until Rusty closes.
    paused: bool,
    /// The tick box of the open question. It counts once the delete goes ahead.
    tick: bool,
}

impl Default for DeleteWarnings {
    fn default() -> Self {
        Self {
            saved: true,
            paused: false,
            tick: false,
        }
    }
}

impl DeleteWarnings {
    pub(super) fn load(dir: Option<&Path>) -> Self {
        Self {
            saved: read_pref(dir, PREF).as_deref().map(str::trim) != Some("off"),
            ..Self::default()
        }
    }

    /// Whether to ask before the delete.
    pub(super) fn ask(&self) -> bool {
        self.saved && !self.paused
    }

    /// The state as the EDIT menu writes it.
    fn value(&self) -> &'static str {
        match (self.saved, self.paused) {
            (false, _) => "off",
            (true, true) => "paused",
            (true, false) => "on",
        }
    }

    /// A question was answered. A ticked box stops the questions for this
    /// session only when the delete went ahead: backing out changes nothing.
    /// Returns whether they stopped just now.
    fn answered(&mut self, deleted: bool) -> bool {
        let stop = std::mem::take(&mut self.tick) && deleted;
        self.paused |= stop;
        stop
    }
}

/// The tick box of a delete question, below its buttons, and where the
/// lasting switch is.
pub(super) fn delete_question_tick(ui: &mut egui::Ui, warnings: &mut DeleteWarnings) {
    ui.separator();
    if ui
        .add(EgMenuItem::new("don't ask again this session").tick(warnings.tick))
        .help(
            "SKIP QUESTION",
            "delete without this question until rusty closes. ctrl+z still brings everything back.",
        )
        .clicked()
    {
        warnings.tick = !warnings.tick;
    }
    eg_menu_note(ui, "for good: edit > ask before deleting");
}

/// The two buttons of a delete question and their keys: true deletes, false
/// keeps. Escape wins over a click in the same frame: nothing goes by accident.
pub(super) fn delete_answer(ui: &mut egui::Ui, verb: &str) -> Option<bool> {
    ui.add_space(4.0);
    let (mut confirm, mut cancel) = ui
        .horizontal(|ui| {
            let mut button =
                |label, keys| ui.add(EgMenuItem::new(label).keys(keys).framed()).clicked();
            (button(verb, "enter"), button("cancel", "esc"))
        })
        .inner;
    // Enter counts when the musician can have read the question: a new press,
    // later than the frame that first painted it. A new window is laid out
    // once before it is painted.
    let id = ui.id().with("delete question");
    let now = ui.ctx().cumulative_frame_nr();
    let painted = ui.is_visible() && !ui.is_sizing_pass() && ui.opacity() > 0.0;
    let shown = ui.data_mut(|data| {
        // The frame that first painted it, and the last one it was drawn in.
        let (first, last) = data.get_temp(id).unwrap_or((now, now));
        let first: u64 = match painted {
            true if last + 1 >= now => first,
            true => now,
            false => now + 1,
        };
        data.insert_temp(id, (first, now));
        first
    });
    let typing = ui.ctx().wants_keyboard_input();
    ui.input_mut(|input| {
        let fresh = input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    repeat: false,
                    ..
                }
            )
        });
        // Taken in any case, so that it does nothing behind the question.
        let enter = !typing && input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
        confirm |= enter && fresh && now > shown;
        cancel |= input.key_pressed(egui::Key::Escape);
    });
    if confirm || cancel {
        ui.data_mut(|data| data.remove_temp::<(u64, u64)>(id));
    }
    (confirm || cancel).then_some(!cancel)
}

impl Studio {
    /// Switch the questions on or off for good.
    pub(super) fn set_delete_warnings(&mut self, on: bool) {
        self.settings.delete_warnings = DeleteWarnings {
            saved: on,
            ..DeleteWarnings::default()
        };
        match self.settings.save(PREF, if on { "on\n" } else { "off\n" }) {
            Ok(()) if on => self.status = "rusty asks before it deletes.".into(),
            Ok(()) => {
                self.status = "deleting without questions. ctrl+z brings things back.".into();
            }
            Err(error) => {
                self.error = Some(format!(
                    "could not save the delete warnings choice: {error}"
                ));
            }
        }
    }

    /// A delete question was answered, after any delete it led to.
    pub(super) fn delete_question_answered(&mut self, deleted: bool) {
        if self.settings.delete_warnings.answered(deleted) && !self.quiet_after_removal() {
            self.status.push_str(NO_MORE_QUESTIONS);
        }
    }

    /// The row in the EDIT menu: the state on the right, a click changes it.
    /// The question sends the user here to stop it "for good", so a click on
    /// "paused" switches the questions off, and the next one on.
    pub(super) fn delete_warnings_menu_row(&mut self, ui: &mut egui::Ui) {
        let warnings = &self.settings.delete_warnings;
        let (asks, saved) = (warnings.ask(), warnings.saved);
        if ui
            .add(EgMenuItem::new("ask before deleting").value(warnings.value(), asks))
            .help("DELETE WARNINGS", HELP)
            .clicked()
        {
            self.set_delete_warnings(!saved);
            ui.close();
        }
    }

    /// The group on the GENERAL page of Settings.
    pub(super) fn settings_delete_warnings(&mut self, ui: &mut egui::Ui) {
        eg_group_row(ui, "delete warnings", None);
        ui.add_space(4.0);
        let asks = self.settings.delete_warnings.ask();
        let row = ui.horizontal(|ui| {
            for (on, label) in [(true, "ON"), (false, "OFF")] {
                if eg_key(
                    ui,
                    ("settings-delete-warnings", label),
                    Vec2::new(96.0, 28.0),
                    label,
                    asks == on,
                    EgKeyStyle::Toggle,
                )
                .help("DELETE WARNINGS", HELP)
                .clicked()
                {
                    self.set_delete_warnings(on);
                }
            }
        });
        self.settings_anchor(ui, "delete warnings", row.response.rect);
    }
}

#[cfg(test)]
#[path = "studio_delete_warnings_tests.rs"]
mod delete_warnings_tests;
