// SPDX-License-Identifier: GPL-3.0-or-later
//! One press of save puts the whole song in its file.
//!
//! A save can't always start when it is asked for: another one still writes,
//! a take runs, or a plug-in owes its settings. So every save goes on a list
//! and starts when nothing is in the way, with the song as it is then. Several
//! presses for one file are one save. A save that failed is tried again only
//! when it was asked for again meanwhile.

use super::*;

const NEWER: &str = "your newest changes are not in the file yet. ctrl+s saves them.";

/// A save that was asked for and has not started.
struct NextSave {
    /// None asks the user for a place.
    path: Option<PathBuf>,
    /// The user's answer for a new place, None for the file the song has.
    copy_media: Option<bool>,
    /// Asked for during a take, which belongs in the file too.
    in_take: bool,
    /// The file has everything but that take.
    after_take: bool,
}

impl NextSave {
    fn to(path: Option<PathBuf>, copy_media: Option<bool>, in_take: bool) -> Self {
        Self {
            path,
            copy_media,
            in_take,
            after_take: false,
        }
    }
}

#[derive(Default)]
pub(super) struct SaveList {
    next: Vec<NextSave>,
    /// Whether the last save copied media, for one more try at a new place.
    copied_media: bool,
    /// The file that could not be written, and why.
    failed: Option<(PathBuf, String)>,
    /// The line that calls the song saved. Other messages can bring it back.
    said_saved: String,
    /// Rusty closes: nobody can answer a question any more.
    quitting: bool,
}

/// What went wrong with a save, in words a musician can act on.
fn plain_error(error: String) -> String {
    // Messages from several modules end with the code of the system.
    let says = |codes: &[&str]| codes.iter().any(|code| error.contains(code));
    if says(&["(os error 28)", "(os error 122)"]) {
        "the disk is full. free some space first.".into()
    } else if says(&["(os error 13)", "(os error 30)"]) {
        "rusty is not allowed to write there. use save as for another folder.".into()
    } else {
        error
    }
}

impl SaveList {
    /// `path` is being written now.
    pub(super) fn started(&mut self, status: &mut String, copied_media: bool) {
        self.copied_media = copied_media;
        if *status == NEWER || self.is_saved_line(status) {
            status.clear();
        }
    }

    /// `path` was not written. Returns what to tell the user.
    pub(super) fn failed(&mut self, path: PathBuf, error: String) -> String {
        let error = plain_error(error);
        self.failed = Some((path, error.clone()));
        error
    }

    fn is_saved_line(&self, status: &str) -> bool {
        !self.said_saved.is_empty() && status.ends_with(&self.said_saved)
    }
}

impl Studio {
    /// A save runs or waits. The song can't be replaced meanwhile.
    pub(super) fn save_unfinished(&self) -> bool {
        self.save_job.is_some() || self.save_waits()
    }

    pub(super) fn save_waits(&self) -> bool {
        !self.recovery.saves.next.is_empty()
    }

    /// The file the song will have once every save so far is done. None when
    /// the user has not chosen one.
    fn save_target(&self) -> Option<PathBuf> {
        match self.recovery.saves.next.last() {
            Some(next) => next.path.clone(),
            None => {
                let running = self.save_job.as_ref().map(|job| &job.path);
                running.or(self.project_path.as_ref()).cloned()
            }
        }
    }

    pub(super) fn save_project(&mut self, save_as: bool) {
        self.forget_failed_save();
        let Some(path) = self.save_target().filter(|_| !save_as) else {
            let next = &mut self.recovery.saves.next;
            if next.last().is_none_or(|last| last.path.is_some()) {
                next.push(NextSave::to(None, None, false));
            }
            self.start_next_save();
            return;
        };
        if self.is_current_file(&path)
            && let Some(reason) = &self.read_only
        {
            self.error = Some(format!("{reason} save did not overwrite it."));
            return;
        }
        self.save_project_to(path, None);
    }

    pub(super) fn collect_all_and_save(&mut self) {
        match self.save_target() {
            Some(path) if self.read_only.is_none() || !self.is_current_file(&path) => {
                self.save_project_to(path, Some(true));
            }
            _ if self.audio_take_active() => {
                self.error = Some("finish the take before collecting project media.".into());
            }
            _ => {
                self.choose_project_to_save(|studio, chosen| match project_folder_target(&chosen) {
                    Ok(path) => studio.save_project_to(path, Some(true)),
                    Err(error) => studio.error = Some(error),
                })
            }
        }
    }

    /// A first save or Save As asks whether to copy the media. Projects that
    /// use template media always copy it.
    fn ask_to_copy_media(&mut self, path: PathBuf) {
        if let Err(error) = self.ensure_safe_save_target(&path) {
            self.error = Some(error);
        } else if self.must_copy_media(true) {
            self.save_project_to(path, Some(true));
        } else {
            self.open_file_window(
                &[
                    "--list",
                    "--title=save rusty project",
                    "--width=500",
                    "--height=220",
                    "--text=choose how to save referenced media",
                    "--column=media handling",
                    "--print-column=1",
                    "--ok-label=save",
                    "--cancel-label=cancel",
                    COPY_MEDIA_CHOICE,
                    KEEP_EXTERNAL_LINKS_CHOICE,
                ],
                |studio, answer| studio.finish_copy_media_choice(path, answer),
            );
        }
    }

    /// Save to `path`, now or as soon as it can be done. `copy_media` is the
    /// answer for a new location, or None when saving the current file again.
    pub(super) fn save_project_to(&mut self, path: PathBuf, copy_media: Option<bool>) {
        self.forget_failed_save();
        if !crate::is_native_project_path(&path) {
            self.error = Some("save rusty projects with the .rusty extension.".into());
            return;
        }
        if copy_media.is_some()
            && let Err(error) = self.ensure_safe_save_target(&path)
        {
            self.error = Some(error);
            return;
        }
        let in_take = self.audio_take_active();
        let last = self.recovery.saves.next.last_mut();
        match last.filter(|last| last.path.as_ref() == Some(&path)) {
            Some(last) => {
                if last.copy_media != Some(true) {
                    last.copy_media = copy_media.or(last.copy_media);
                }
                last.in_take |= in_take;
                last.after_take = false;
            }
            None => {
                let next = NextSave::to(Some(path), copy_media, in_take);
                self.recovery.saves.next.push(next);
            }
        }
        self.start_next_save();
    }

    /// The user agreed to replace the changed file at `path`.
    pub(super) fn replace_changed_file(&mut self, path: PathBuf, copy_media: Option<bool>) {
        if !self.next_save_is(&path) {
            let next = NextSave::to(Some(path), copy_media, false);
            self.recovery.saves.next.insert(0, next);
        }
        self.start_next_save();
    }

    /// The changed file at `path` stays as it is.
    pub(super) fn keep_changed_file(&mut self, path: &Path) {
        if self.next_save_is(path) {
            self.recovery.saves.next.remove(0);
        }
    }

    fn next_save_is(&self, path: &Path) -> bool {
        let next = self.recovery.saves.next.first();
        next.is_some_and(|next| next.path.as_deref() == Some(path))
    }

    /// `path` is being written, or will be. A file there is this song's own.
    pub(super) fn saves_to(&self, path: &Path) -> bool {
        let next = &self.recovery.saves.next;
        self.save_job.as_ref().is_some_and(|job| job.path == path)
            || next.iter().any(|next| next.path.as_deref() == Some(path))
    }

    /// Start the first save on the list if nothing is in its way. False when
    /// none began, not even with a question to the user.
    pub(super) fn start_next_save(&mut self) -> bool {
        while let Some(next) = self.recovery.saves.next.first() {
            let take = self.audio_take_active();
            if self.audio_take_present()
                || self.plugin_starts.keeps_settings()
                || take && (next.after_take || next.path.is_none())
            {
                return false;
            }
            let copy_media = next.copy_media;
            let Some(path) = next.path.clone() else {
                // Its answer goes on this list, so a running save is no reason
                // to wait.
                if self.file_window.is_some() {
                    return false;
                }
                self.recovery.saves.next.remove(0);
                if self.recovery.saves.quitting {
                    continue;
                }
                self.choose_project_to_save(|studio, chosen| {
                    match project_folder_target(&chosen) {
                        Ok(path) => studio.ask_to_copy_media(path),
                        Err(error) => studio.error = Some(error),
                    }
                });
                return self.file_window.is_some();
            };
            if self.save_job.is_some() {
                return false;
            }
            if let Some(now) = self.changed_on_disk(&path) {
                // It stays on the list until the user has answered.
                if self.file_window.is_some() {
                    return false;
                }
                if !self.recovery.saves.quitting {
                    self.ask_to_replace_changed_file(path, copy_media, now);
                    if self.file_window.is_some() {
                        return true;
                    }
                }
                self.recovery.saves.next.remove(0);
                continue;
            }
            let next = self.recovery.saves.next.remove(0);
            let copy_media = if self.is_current_file(&path) {
                copy_media
            } else {
                // The first save to this new place failed.
                copy_media.or(Some(self.recovery.saves.copied_media))
            };
            if copy_media.is_some()
                && let Err(error) = self.ensure_safe_save_target(&path)
            {
                self.error = Some(error);
                continue;
            }
            if take && next.in_take {
                // What is there goes into the file now, the take when it ends.
                let rest = NextSave {
                    after_take: true,
                    ..next
                };
                self.recovery.saves.next.insert(0, rest);
            }
            let uncaptured = self.capture_plugin_states_for_save();
            let copy_media =
                copy_media.unwrap_or(false) || self.must_copy_media(copy_media.is_some());
            self.start_save_with_media(path, copy_media);
            if let Some(job) = &mut self.save_job {
                job.uncaptured = uncaptured;
                return true;
            }
        }
        false
    }

    /// Rusty closes now. Make the saves that were asked for, as far as nobody
    /// has to answer a question. The last autosave keeps the rest.
    pub(super) fn finish_saves(&mut self) {
        self.recovery.saves.quitting = true;
        if self.save_waits() {
            self.end_removal_wait();
            if self.save_job.is_some() && self.has_unsaved_work() {
                // The desktop may not wait for a second save.
                self.start_autosave();
            }
        }
        self.start_next_save();
        self.wait_for_save();
    }

    /// Block until the running save and those after it finish (quit, tests).
    pub(super) fn wait_for_save(&mut self) {
        while let Some(job) = self.save_job.take() {
            let result = job
                .rx
                .recv_timeout(Duration::from_secs(30))
                .unwrap_or_else(|_| {
                    // It may still write, so nothing else may write there.
                    self.recovery.saves.next.clear();
                    Err("save did not finish".into())
                });
            self.finish_save(job, result);
        }
    }

    /// The user asks again, so the last failure is no news any more.
    fn forget_failed_save(&mut self) {
        if self.save_job.is_none()
            && let Some((_, error)) = self.recovery.saves.failed.take()
            && self.error.as_ref() == Some(&error)
        {
            self.error = None;
        }
    }

    /// `path` holds what its last save asked for.
    pub(super) fn settle_failed_save(&mut self, path: &Path) {
        let failed = &self.recovery.saves.failed;
        if failed.as_ref().is_some_and(|(failed, _)| failed == path) {
            self.forget_failed_save();
        }
        if self.error.as_deref() == Some(STILL_SAVING) {
            self.error = None;
        }
    }

    /// Call the song saved, unless the file lacks something.
    pub(super) fn say_saved(&mut self, line: String, note: &str) {
        self.status = line + note;
        self.recovery.saves.said_saved.clone_from(&self.status);
        if self.save_waits() {
            // `save_line` says when the rest follows.
            self.status.clear();
        } else if self.newer_than_file() {
            self.status = format!("{NEWER}{note}");
        }
    }

    fn newer_than_file(&self) -> bool {
        self.audio_take_active() || self.has_unsaved_work()
    }

    /// Before the status line is drawn: "saved" is over with the next change.
    pub(super) fn settle_saved_line(&mut self) {
        let saves = &self.recovery.saves;
        if saves.is_saved_line(&self.status) && self.newer_than_file() {
            let before = self.status.len() - self.recovery.saves.said_saved.len();
            self.status.truncate(before);
            self.status.push_str(NEWER);
        }
    }

    /// What becomes of the saves that were asked for.
    pub(super) fn save_line(&self) -> Option<String> {
        let name = |path: &Path| {
            let name = path.file_name().unwrap_or_default();
            name.to_string_lossy().into_owned()
        };
        let saves = &self.recovery.saves;
        let next = saves.next.first();
        if let Some(job) = &self.save_job {
            let then = if self.recovery.closing() == Closing::Saving {
                " rusty closes when the song is in the file."
            } else if next.is_none() {
                ""
            } else if saves.next.iter().any(|next| next.path.is_none()) {
                " then rusty asks where to save."
            } else if self.audio_take_active() {
                " one more save follows when the take ends."
            } else {
                " one more save follows with your newest changes."
            };
            return Some(format!("saving {}…{then}", name(&job.path)));
        }
        if let Some(next) = next {
            let line = if self.audio_take_active() {
                if next.path.is_some() {
                    "recording. rusty saves when the take ends."
                } else {
                    "recording. rusty asks where to save when the take ends."
                }
            } else if self.plugin_starts.keeps_settings() {
                "rusty is keeping your plug-in settings, then it saves."
            } else {
                return None;
            };
            return Some(line.into());
        }
        let (path, error) = saves.failed.as_ref()?;
        let why = if self.error.as_ref() == Some(error) {
            String::new()
        } else {
            format!(" {}.", error.trim_end_matches('.'))
        };
        Some(format!(
            "{} is not saved.{why} ctrl+s tries again.",
            name(path)
        ))
    }
}

#[cfg(test)]
#[path = "studio_saving_tests.rs"]
mod saving_tests;
