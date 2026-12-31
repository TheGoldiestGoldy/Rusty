// SPDX-License-Identifier: GPL-3.0-or-later
// Closing the window without losing work: the save / discard / cancel
// question and the save it waits for.

use super::*;

/// Where closing the window stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Closing {
    #[default]
    No,
    /// The save / discard / cancel question is on screen.
    Asking,
    /// The window closes once the running save has finished well.
    Saving,
    /// That save has finished.
    Saved,
    /// The user gave up every edit up to this history revision.
    Discarded(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UnsavedChoice {
    Save,
    Discard,
    Cancel,
}

/// The question that New Project and closing the window ask about unsaved
/// work. `help` explains save and discard.
pub(super) fn ask_about_unsaved(
    ctx: &egui::Context,
    id: &'static str,
    question: &str,
    help: [&str; 2],
) -> Option<UnsavedChoice> {
    let mut choice = None;
    egui::Modal::new(egui::Id::new(id)).show(ctx, |ui| {
        ui.set_min_width(380.0);
        ui.label(
            egui::RichText::new("unsaved changes")
                .font(eg_display(15.0))
                .color(EG_BONE),
        );
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(question)
                .font(eg_mono(10.5))
                .color(EG_ASH),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui
                .add(egui::Button::new("save"))
                .help("SAVE", help[0])
                .clicked()
            {
                choice = Some(UnsavedChoice::Save);
            }
            if ui
                .add(egui::Button::new("discard"))
                .help("DISCARD", help[1])
                .clicked()
            {
                choice = Some(UnsavedChoice::Discard);
            }
            if ui
                .add(egui::Button::new("cancel"))
                .help("CANCEL", "keep this project and every edit.")
                .clicked()
            {
                choice = Some(UnsavedChoice::Cancel);
            }
        });
    });
    if choice.is_none() && ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
        choice = Some(UnsavedChoice::Cancel);
    }
    choice
}

impl Studio {
    /// Work that no project file holds yet.
    pub(super) fn has_unsaved_work(&self) -> bool {
        self.dirty
            || self.plugin_starts.keeps_settings()
            || self.pending_plugin_values() != self.recovery.values_in_file()
    }

    /// A question about unsaved work is on screen, so editing keys wait.
    pub(super) fn asks_about_unsaved_work(&self) -> bool {
        self.new_project_prompt.is_some() || self.recovery.closing() == Closing::Asking
    }

    /// The user gave up everything that is unsaved now. A later edit asks again.
    pub(super) fn edits_discarded(&self) -> bool {
        self.recovery.closing() == Closing::Discarded(self.history.revision())
    }

    /// Something closing would cut short and no save can keep.
    fn close_blocked(&self) -> Option<&'static str> {
        if self.audio_take_active() {
            Some("stop recording, then close rusty.")
        } else if self.plugin_starts.keeps_settings() {
            Some("rusty is keeping your plug-in settings. wait a moment, then close rusty.")
        } else if self.export_job.is_some() {
            Some("an export is still running. wait for it or cancel it, then close rusty.")
        } else {
            None
        }
    }

    /// Whether the window may close now. If not, this asks or says why.
    fn may_close(&mut self) -> bool {
        if let Some(reason) = self.close_blocked() {
            self.error = Some(reason.into());
            return false;
        }
        if self.edits_discarded() {
            return true;
        }
        // A save that hangs, on a dead network folder say, must not keep the
        // window for ever. Exiting still autosaves the song.
        const PATIENCE: Duration = Duration::from_secs(30);
        if self
            .save_job
            .as_ref()
            .is_some_and(|job| job.started.elapsed() > PATIENCE)
        {
            return true;
        }
        if matches!(self.recovery.closing(), Closing::Asking | Closing::Saving) {
            return false;
        }
        if self.save_unfinished() {
            // Its result decides. A New Project must not start meanwhile.
            self.pending_after_save = None;
            self.recovery.set_closing(Closing::Saving);
            return false;
        }
        if !self.has_unsaved_work() {
            return true;
        }
        self.new_project_prompt = None;
        self.recovery.set_closing(Closing::Asking);
        false
    }

    /// Once a frame, after this frame's edits and save result are in. The
    /// window closes unless `CancelClose` is sent in the same frame.
    pub(super) fn poll_close(&mut self, ctx: &egui::Context) {
        match self.recovery.closing() {
            // Refused, cancelled or failed. The save has said why. One that
            // follows a take leaves the window open.
            Closing::Saving
                if self.save_job.is_none()
                    && self.file_window.is_none()
                    && (!self.save_waits() || self.audio_take_active()) =>
            {
                self.recovery.set_closing(Closing::No);
            }
            // An edit or a plug-in value came too late for that file.
            Closing::Saved if self.has_unsaved_work() => {
                self.recovery.set_closing(Closing::Asking);
                ctx.request_repaint();
            }
            Closing::Saved => {
                self.recovery.set_closing(Closing::No);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            _ => {}
        }
        // `poll_file_window` already keeps the window open for its answer.
        if self.file_window.is_none()
            && ctx.input(|input| input.viewport().close_requested())
            && !self.may_close()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.request_repaint();
        }
    }

    /// A save has finished well. `poll_close` closes a window that waited.
    pub(super) fn close_after_save(&mut self) {
        if self.recovery.closing() == Closing::Saving {
            self.recovery.set_closing(Closing::Saved);
        }
    }

    pub(super) fn close_window(&mut self, ctx: &egui::Context) {
        if self.recovery.closing() != Closing::Asking {
            return;
        }
        let question = format!("save \"{}\" before closing rusty?", self.project.name);
        let help = [
            "save this project, then close rusty.",
            "close without these edits. nothing is kept to recover.",
        ];
        if let Some(choice) = ask_about_unsaved(ctx, "close_prompt", &question, help) {
            self.answer_close(ctx, choice);
        }
    }

    pub(super) fn answer_close(&mut self, ctx: &egui::Context, choice: UnsavedChoice) {
        match choice {
            UnsavedChoice::Save => {
                self.recovery.set_closing(Closing::Saving);
                // A read-only project cannot be saved over, so ask for a place.
                self.save_project(self.read_only.is_some());
            }
            UnsavedChoice::Discard => {
                self.history.sync(&mut self.project);
                self.recovery
                    .set_closing(Closing::Discarded(self.history.revision()));
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            UnsavedChoice::Cancel => self.recovery.set_closing(Closing::No),
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
#[path = "studio_close_tests.rs"]
mod close_tests;
