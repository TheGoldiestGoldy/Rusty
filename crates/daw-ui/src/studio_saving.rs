// SPDX-License-Identifier: GPL-3.0-or-later
//! One press of save puts the whole song in its file.
//!
//! A save can't always start when it is asked for: another one still writes,
//! a stopped take is just coming into the song, or a plug-in owes its settings.
//! So every save goes on a list and starts when nothing is in the way, with the
//! song as it is then. Several presses for one file are one save. A save that
//! failed is tried again only when it was asked for again meanwhile.
//!
//! A take that runs holds nothing back. It is not in the song yet, so the file
//! gets what is there, and one more save follows with the take.

use super::*;
use daw_core::plugin_state::PendingPluginValues;

const NEWER: &str = "your newest changes are not in the file yet. ctrl+s saves them.";

/// The song as a save writes it.
pub(super) struct SongToSave {
    pub(super) snapshot: ProjectSnapshot,
    pub(super) values: Vec<PendingPluginValues>,
    pub(super) revision: u64,
    /// Plug-ins whose latest state it lacks, and why.
    pub(super) uncaptured: Vec<String>,
    /// The notes of the takes it holds, which go once it is written.
    pub(super) takes: Vec<PathBuf>,
}

/// A save that was asked for and has not started.
struct NextSave {
    /// None asks the user for a place.
    path: Option<PathBuf>,
    /// The user's answer for a new place, None for the file the song has.
    copy_media: Option<bool>,
    /// The song when Save As was pressed after it. What the user changes
    /// later belongs to the other file. None takes the song at the start.
    song: Option<SongToSave>,
    /// It failed just now and is tried because save was pressed meanwhile.
    retry: bool,
    /// Asked for before the take of now, which it need not wait for.
    early: bool,
    /// Asked for during that take, which belongs in the file too.
    in_take: bool,
    /// The file has everything but that take.
    after_take: bool,
}

impl NextSave {
    fn to(path: Option<PathBuf>, copy_media: Option<bool>, in_take: bool) -> Self {
        Self {
            path,
            copy_media,
            song: None,
            retry: false,
            early: !in_take,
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
    /// The file that gets the song after all if the user cancels Save As:
    /// save was asked for something that only the other file would hold.
    owed: Option<PathBuf>,
    /// What the user still has to hear about a save that went well.
    note: String,
    /// The line that calls the song saved. Other messages can bring it back.
    said_saved: String,
    /// The same line while the status tells of a Record press that waits.
    beside_record: String,
    /// The last error that a save showed. It is no reason to drop a take.
    complaint: Option<String>,
    /// Why the last autosave could not be written. It stays on the screen
    /// until one works or the song is in its file.
    no_copy: Option<String>,
    /// Rusty closes: nobody can answer a question any more.
    quitting: bool,
}

/// What went wrong with a save, in words a musician can act on.
fn plain_error(error: String) -> String {
    // Messages from several modules end with the code of the system. Reading
    // the song's sounds can fail for want of permission too.
    const WRITES: [&str; 7] = [
        "create ",
        "write ",
        "sync ",
        "publish ",
        "remove owned media",
        "commit project save",
        "not saved: the older project file could not be copied",
    ];
    let start = error.to_lowercase();
    let writing = WRITES.iter().any(|write| start.starts_with(write));
    let says = |codes: &[&str]| codes.iter().any(|code| error.contains(code));
    if says(&["(os error 28)", "(os error 122)"]) {
        "the disk is full. free some space first.".into()
    } else if writing && says(&["(os error 13)", "(os error 30)"]) {
        "rusty is not allowed to write there. use save as for another folder.".into()
    } else {
        error
    }
}

impl SaveList {
    /// `path` is being written now.
    pub(super) fn started(&mut self, status: &mut String, copied_media: bool) {
        self.copied_media = copied_media;
        self.beside_record.clear();
        if *status == NEWER || self.is_saved_line(status) {
            status.clear();
        }
    }

    /// Whether a save showed `error`. The status line keeps telling of a
    /// save that failed, so nothing else has to.
    pub(super) fn complained(&self, error: &str) -> bool {
        self.complaint.as_deref() == Some(error)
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
    /// the user has not chosen one, or a Save As is still to ask.
    fn save_target(&self) -> Option<PathBuf> {
        let last = self.recovery.saves.next.last();
        if last.is_some_and(|last| last.path.is_none()) {
            return None;
        }
        self.known_file()
    }

    /// The same without that Save As. After a failed save it is the file that
    /// failed, never the one before it.
    fn known_file(&self) -> Option<PathBuf> {
        let saves = &self.recovery.saves;
        let next = saves.next.iter().rev().find_map(|next| next.path.as_ref());
        let running = self.save_job.as_ref().map(|job| &job.path);
        let failed = saves.failed.as_ref().map(|(path, _)| path);
        let own = self.project_path.as_ref();
        next.or(running).or(failed).or(own).cloned()
    }

    /// Save As came to nothing. Make the save that relied on it.
    fn list_owed_save(&mut self) {
        if self.recovery.saves.next.is_empty()
            && let Some(path) = self.recovery.saves.owed.take()
        {
            let next = NextSave::to(Some(path), None, false);
            self.recovery.saves.next.push(next);
        }
    }

    /// Show what is wrong with a save.
    pub(super) fn complain_about_save(&mut self, error: String) {
        self.recovery.saves.complaint = Some(error.clone());
        self.error = Some(error);
    }

    /// An autosave was not written. That is no reason to drop a take either,
    /// and it pushes no other message aside: one can follow every take.
    pub(super) fn autosave_failed(&mut self, error: String) {
        let error = format!("autosave warning: {error}");
        let saves = &self.recovery.saves;
        if (self.error.as_deref()).is_none_or(|shown| saves.complained(shown)) {
            self.complain_about_save(error.clone());
        }
        self.recovery.saves.no_copy = Some(error);
    }

    /// What a failed autosave left without a copy is in a file now.
    pub(super) fn forget_failed_autosave(&mut self) {
        let error = self.recovery.saves.no_copy.take();
        if error.is_some() && self.error == error {
            self.error = None;
        }
    }

    /// `path` was not written.
    pub(super) fn save_failed(&mut self, path: PathBuf, error: String) {
        let error = plain_error(error);
        for next in &mut self.recovery.saves.next {
            next.retry = true;
        }
        self.recovery.saves.failed = Some((path, error.clone()));
        self.complain_about_save(error);
    }

    pub(super) fn save_project(&mut self, save_as: bool) {
        let Some(path) = self.save_target().filter(|_| !save_as) else {
            self.ask_where_to_save(save_as);
            return;
        };
        if self.is_current_file(&path)
            && let Some(reason) = &self.read_only
        {
            self.complain_about_save(format!("{reason} save did not overwrite it."));
            return;
        }
        self.save_project_to(path, None);
    }

    fn ask_where_to_save(&mut self, save_as: bool) {
        let asked = |next: &NextSave| next.path.is_none();
        if self.recovery.saves.next.last().is_some_and(asked) {
            if !save_as {
                // Save, after a Save As that is still to ask.
                self.recovery.saves.owed = self.known_file();
            }
        } else {
            if !self.recovery.saves.next.is_empty() {
                let song = self.song_to_save();
                let last = self.recovery.saves.next.last_mut();
                let last = last.expect("the list is not empty");
                last.song = Some(song);
                if last.in_take {
                    self.recovery.saves.owed.clone_from(&last.path);
                }
                (last.early, last.in_take, last.after_take) = (true, false, false);
            }
            self.recovery
                .saves
                .next
                .push(NextSave::to(None, None, false));
        }
        self.start_next_save();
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
        if !crate::is_native_project_path(&path) {
            self.complain_about_save("save rusty projects with the .rusty extension.".into());
            return;
        }
        if copy_media.is_some()
            && let Err(error) = self.ensure_safe_save_target(&path)
        {
            self.complain_about_save(error);
            return;
        }
        self.recovery.saves.owed = None;
        let in_take = self.audio_take_active();
        let last = self.recovery.saves.next.last_mut();
        match last.filter(|last| last.path.as_ref() == Some(&path)) {
            Some(last) => {
                if last.copy_media != Some(true) {
                    last.copy_media = copy_media.or(last.copy_media);
                }
                last.retry = false;
                last.early |= !in_take;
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

    fn song_to_save(&mut self) -> SongToSave {
        let uncaptured = self.capture_plugin_states_for_save();
        SongToSave {
            uncaptured,
            ..self.song_without_asking_plugins()
        }
    }

    pub(super) fn song_without_asking_plugins(&mut self) -> SongToSave {
        let values = self.pending_plugin_values();
        self.settle_take_note();
        SongToSave {
            takes: self.recovery.takes.in_song(),
            snapshot: self
                .history
                .snapshot(&mut self.project)
                .with_pending_plugin_values(values.clone()),
            values,
            revision: self.history.revision(),
            uncaptured: Vec::new(),
        }
    }

    /// Start the first save on the list if nothing is in its way. False when
    /// none began, not even with a question to the user.
    pub(super) fn start_next_save(&mut self) -> bool {
        let take = self.audio_take_active();
        if !take {
            // The take they waited for is in the song. The next one can start
            // before their turn comes, and is none of their business.
            for next in &mut self.recovery.saves.next {
                (next.early, next.in_take, next.after_take) = (true, false, false);
            }
        }
        if !take && self.file_window.is_none() {
            self.list_owed_save();
        }
        // A file window takes all keys, also the one that stops a take.
        let may_ask = !take && !self.recorder_has_queued_intent() && self.file_window.is_none();
        while let Some(next) = self.recovery.saves.next.first() {
            if self.recorder_is_finalizing() && !next.early
                || self.plugin_starts.keeps_settings()
                || take && next.after_take
            {
                return false;
            }
            let copy_media = next.copy_media;
            let Some(path) = next.path.clone() else {
                // Its answer goes on this list, so a running save is no reason
                // to wait.
                if !may_ask {
                    return false;
                }
                self.recovery.saves.next.remove(0);
                if self.recovery.saves.quitting {
                    self.list_owed_save();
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
                if !may_ask {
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
                self.complain_about_save(error);
                continue;
            }
            let again = take && next.in_take;
            if again {
                // What is there goes into the file now, the take when it ends.
                let rest = NextSave {
                    after_take: true,
                    ..NextSave::to(Some(path.clone()), copy_media, true)
                };
                self.recovery.saves.next.insert(0, rest);
            }
            if !next.retry {
                self.forget_failed_save();
            }
            let song = match next.song {
                Some(song) => song,
                None => self.song_to_save(),
            };
            // Copying every sound would keep the disk busy that an audio take
            // is written to. The save after the take does it.
            let copies_later = again && self.audio_take_present();
            let copy_media = copy_media.unwrap_or(false) && !copies_later
                || self.must_copy_media(copy_media.is_some());
            self.start_save_of(path, copy_media, song);
            if self.save_job.is_some() {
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
            // Plug-ins of a stream that closed answer within about a second.
            let limit = Instant::now() + Duration::from_secs(3);
            let ctx = egui::Context::default();
            while !self.poll_closing_plugins(&ctx) && Instant::now() < limit {
                std::thread::sleep(Duration::from_millis(5));
            }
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

    /// Another save starts, or the song is in a file.
    fn forget_failed_save(&mut self) {
        self.recovery.saves.failed = None;
        self.drop_complaint();
    }

    fn drop_complaint(&mut self) {
        let error = self.error.as_deref();
        if error.is_some_and(|error| self.recovery.saves.complained(error)) {
            self.error = None;
        }
    }

    /// The song is in a file. Whatever failed before is over: that file holds
    /// all of it.
    pub(super) fn settle_failed_save(&mut self, note: String) {
        self.forget_failed_save();
        self.forget_failed_autosave();
        if !note.is_empty() {
            self.recovery.saves.note = note;
        }
    }

    /// Call the song saved, unless the file lacks something.
    pub(super) fn say_saved(&mut self, line: String) {
        if self.audio_take_active() {
            // The status tells of the take, `save_line` of a save that waits.
            return;
        }
        let note = std::mem::take(&mut self.recovery.saves.note);
        let mut line = line + &note;
        self.recovery.saves.said_saved.clone_from(&line);
        if self.save_waits() {
            line.clear();
            self.recovery.saves.note = note;
        } else if self.newer_than_file() {
            line = format!("{NEWER}{note}");
        }
        if self.recorder_has_queued_intent() {
            self.recovery.saves.beside_record = line;
        } else {
            self.status = line;
        }
    }

    fn newer_than_file(&self) -> bool {
        self.audio_take_active() || self.has_unsaved_work()
    }

    /// Before the status line is drawn: "saved" is over with the next change.
    pub(super) fn settle_saved_line(&mut self) {
        if !self.recovery.saves.beside_record.is_empty() {
            if self.audio_take_active() {
                self.recovery.saves.beside_record.clear();
            } else if self.newer_than_file() {
                self.recovery.saves.beside_record = NEWER.into();
            }
        }
        let saves = &self.recovery.saves;
        if saves.is_saved_line(&self.status) && self.newer_than_file() {
            let before = self.status.len() - self.recovery.saves.said_saved.len();
            self.status.truncate(before);
            self.status.push_str(NEWER);
        }
    }

    /// Why there is no recovery copy, unless the red message says it.
    pub(super) fn no_copy_line(&self) -> Option<&str> {
        let no_copy = self.recovery.saves.no_copy.as_deref()?;
        (self.error.as_deref() != Some(no_copy)).then_some(no_copy)
    }

    /// What becomes of the saves that were asked for.
    pub(super) fn save_line(&self) -> Option<String> {
        let name = |path: &Path| {
            let name = path.file_name().unwrap_or_default();
            name.to_string_lossy().into_owned()
        };
        let why = |error: &String| {
            if self.error.as_ref() == Some(error) {
                String::new()
            } else {
                format!(" {}.", error.trim_end_matches('.'))
            }
        };
        const KEEPS_SETTINGS: &str = "rusty is keeping your plug-in settings, then it saves.";
        let saves = &self.recovery.saves;
        let next = saves.next.first();
        if let Some(job) = &self.save_job {
            let then = if self.recovery.closing() == Closing::Saving {
                " rusty closes when the song is in the file."
            } else if next.is_none() {
                ""
            } else if saves.next.iter().any(|next| next.path.is_none()) {
                " then rusty asks where to save."
            } else if self.audio_take_active() && next.is_some_and(|next| !next.early) {
                " one more save follows when the take ends."
            } else {
                " one more save follows with your newest changes."
            };
            return Some(format!("saving {}…{then}", name(&job.path)));
        }
        if let Some(next) = next {
            let line = if self.audio_take_active() || self.recorder_has_queued_intent() {
                let Some(path) = &next.path else {
                    return Some("recording. rusty asks where to save when the take ends.".into());
                };
                if let Some((path, error)) = &saves.failed {
                    return Some(format!(
                        "{} could not be written.{} rusty tries again when the take ends.",
                        name(path),
                        why(error)
                    ));
                }
                if !next.after_take {
                    if self.plugin_starts.keeps_settings() && !self.recorder_is_finalizing() {
                        // Record asked a plug-in a moment ago. The take itself
                        // is in nobody's way.
                        KEEPS_SETTINGS
                    } else {
                        "recording. rusty saves when the take ends."
                    }
                } else if self.has_unsaved_work() {
                    "your newest changes and this take are not in the file yet. rusty saves when the take ends."
                } else {
                    let copies = if next.copy_media == Some(true) {
                        " and copies the sounds"
                    } else {
                        ""
                    };
                    return Some(format!(
                        "{} has everything but this take. rusty saves{copies} when the take ends.",
                        name(path)
                    ));
                }
            } else if self.plugin_starts.keeps_settings() {
                KEEPS_SETTINGS
            } else {
                return None;
            };
            return Some(line.into());
        }
        let Some((path, error)) = &saves.failed else {
            let line = &saves.beside_record;
            return (!line.is_empty()).then(|| line.clone());
        };
        Some(format!(
            "{} is not saved.{} ctrl+s tries again.",
            name(path),
            why(error)
        ))
    }
}

#[cfg(test)]
#[path = "studio_saving_tests.rs"]
pub(super) mod saving_tests;
