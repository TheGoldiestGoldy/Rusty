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
    pub(super) fn ask(self) -> bool {
        self.saved && !self.paused
    }

    /// The state as the EDIT menu writes it.
    fn value(self) -> &'static str {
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

/// The tick box of a delete question, and where the lasting switch is.
pub(super) fn delete_question_tick(ui: &mut egui::Ui, warnings: &mut DeleteWarnings) {
    ui.checkbox(&mut warnings.tick, "don't ask again this session")
        .help(
            "SKIP QUESTION",
            "delete without this question until rusty closes. ctrl+z still brings everything back.",
        );
    ui.weak("edit > ask before deleting turns it off for good.");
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
        if self.settings.delete_warnings.answered(deleted) {
            self.status
                .push_str(" no more delete questions until rusty closes.");
        }
    }

    /// The row in the EDIT menu: the state on the right, a click changes it.
    pub(super) fn delete_warnings_menu_row(&mut self, ui: &mut egui::Ui) {
        let warnings = self.settings.delete_warnings;
        if ui
            .add(EgMenuItem::new("ask before deleting").value(warnings.value(), warnings.ask()))
            .help("DELETE WARNINGS", HELP)
            .clicked()
        {
            self.set_delete_warnings(!warnings.ask());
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
