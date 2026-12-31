// SPDX-License-Identifier: GPL-3.0-or-later
// Questions before a delete, and the ways to stop them. Rusty asks before it
// removes a channel, by key or by menu, and before a clip's menu deletes the
// clip. The questions stop for one session with the tick box in a question,
// or for good from the EDIT menu and from SETTINGS > GENERAL. Everything they
// cover comes back with undo. Clips, notes, points and devices deleted with a
// key never asked. Questions about files on disk are not covered and stay.
//
// One question can't be switched off: a plug-in did not hand over its latest
// sound, so undo could not bring back what is removed as it sounds now.

use super::*;

/// Preference file. `off` stops the questions for good.
const PREF: &str = "delete-warnings";
const HELP: &str = "ask before a channel is removed and before a menu deletes a clip. off deletes at once. ctrl+z brings back what was deleted.";

/// A delete that undo cannot fully bring back. It waits for an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LossyDelete {
    Channels(Vec<u64>),
    Devices(u64, Vec<StripDevice>),
}

/// Whether Rusty asks before it removes a channel or a clip from its menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DeleteWarnings {
    /// The saved choice.
    saved: bool,
    /// Ticked in a question: no more questions until Rusty closes.
    paused: bool,
    /// The tick box of the open question. It counts once the delete goes ahead.
    tick: bool,
    lossy: Option<LossyDelete>,
}

impl Default for DeleteWarnings {
    fn default() -> Self {
        Self {
            saved: true,
            paused: false,
            tick: false,
            lossy: None,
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
    // In line with the text above, not indented like a menu.
    ui.spacing_mut().button_padding.x = 0.0;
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
    let typing = ui.ctx().wants_keyboard_input();
    ui.input_mut(|input| {
        confirm |= !typing && input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
        cancel |= input.key_pressed(egui::Key::Escape);
    });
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
        if self.settings.delete_warnings.answered(deleted) {
            self.status
                .push_str(" no more delete questions until rusty closes.");
        }
    }

    /// Whether a delete waits for an answer.
    pub(super) fn delete_question_open(&self) -> bool {
        self.clip_delete.is_some()
            || !self.track_delete.is_empty()
            || self.settings.delete_warnings.lossy.is_some()
    }

    pub(super) fn ask_despite_loss(&mut self, delete: LossyDelete) {
        self.settings.delete_warnings.lossy = Some(delete);
    }

    /// The project was replaced, and its ids mean something else now.
    pub(super) fn forget_lossy_delete(&mut self) {
        self.settings.delete_warnings.lossy = None;
    }

    /// The question no setting switches off.
    pub(super) fn draw_lossy_delete_window(&mut self, ctx: &egui::Context) {
        let tracks = &self.project.tracks;
        let name = match &self.settings.delete_warnings.lossy {
            None => return,
            Some(LossyDelete::Channels(ids)) if ids.len() > 1 => {
                Some(format!("{} channels", ids.len()))
            }
            Some(LossyDelete::Channels(ids)) => tracks
                .iter()
                .find(|track| ids.contains(&track.id))
                .map(|track| format!("‘{}’", track.name)),
            Some(LossyDelete::Devices(_, devices)) if devices.len() > 1 => {
                Some(format!("{} devices", devices.len()))
            }
            Some(LossyDelete::Devices(owner, devices)) => devices
                .first()
                .and_then(|device| self.device_name(*owner, *device)),
        };
        let Some(name) = name else {
            // It went another way meanwhile, such as by undo.
            self.settings.delete_warnings.lossy = None;
            return;
        };
        let mut answer = None;
        eg_window("can't undo fully")
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(420.0);
                ui.label(format!("remove {name}?"));
                ui.weak(
                    "a plug-in did not hand over its latest sound. ctrl+z brings it back with the settings it had before.",
                );
                answer = delete_answer(ui, "remove");
            });
        let Some(deleted) = answer else { return };
        let Some(delete) = self.settings.delete_warnings.lossy.take() else {
            return;
        };
        if !deleted {
            return;
        }
        match delete {
            LossyDelete::Channels(ids) => {
                if self.channels_can_go() {
                    self.take_out_tracks(&ids);
                }
            }
            LossyDelete::Devices(owner, devices) => self.take_out_devices(owner, &devices),
        }
    }

    /// The row in the EDIT menu: the state on the right, a click changes it.
    pub(super) fn delete_warnings_menu_row(&mut self, ui: &mut egui::Ui) {
        let warnings = &self.settings.delete_warnings;
        let asks = warnings.ask();
        if ui
            .add(EgMenuItem::new("ask before deleting").value(warnings.value(), asks))
            .help("DELETE WARNINGS", HELP)
            .clicked()
        {
            self.set_delete_warnings(!asks);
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
