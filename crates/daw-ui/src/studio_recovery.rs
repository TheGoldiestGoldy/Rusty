// SPDX-License-Identifier: GPL-3.0-or-later
// What protects unsaved work: the autosave clock and job, this window's
// session lock, the recovery offers and the media copied for a template.

use super::*;
use daw_core::plugin_state::PendingPluginValues;

/// What the running autosave job turned out to be.
pub(super) enum AutosavePoll {
    /// No job, or one that belonged to a replaced project has ended.
    Idle,
    Running,
    Saved,
    Failed(String),
}

/// Whether a revision needs an autosave now.
pub(super) enum AutosaveDue {
    /// The last autosave already holds it.
    Saved,
    /// Less than a minute since the last one started.
    Wait,
    Now,
}

/// Start of the folder name of work that has no project folder of its own.
pub(super) const SESSION_FOLDER: &str = "session-";

/// Remove `dir` if it is a session folder with nothing in it. One that holds
/// an autosave is never removed here: it may be the only copy of that work.
pub(super) fn remove_empty_session_folder(dir: &Path) {
    let own_name = dir.file_name().unwrap_or_default().to_string_lossy();
    if own_name.starts_with(SESSION_FOLDER) {
        // Fails for a folder that is not empty.
        let _ = std::fs::remove_dir(dir);
    }
}

fn new_session_id() -> u64 {
    use std::hash::BuildHasher;
    std::collections::hash_map::RandomState::new().hash_one(std::process::id())
}

pub(super) struct RecoveryState {
    /// History revision last written to an autosave.
    autosaved_revision: u64,
    last_autosave: Instant,
    /// A take ended and no autosave began since. The next one does not wait
    /// for its minute.
    take_ended: bool,
    autosave_job: Option<AutosaveJob>,
    /// App state root (~/.local/share/rustie). None in unit tests so they
    /// never read or write the real user profile.
    state_root: Option<PathBuf>,
    /// Instance folders whose removal waits for a running save to finish.
    deferred_instance_cleanup: Vec<PathBuf>,
    /// Stale session locks found at startup, with their best autosave.
    pending_sessions: Vec<StaleSession>,
    show_sessions: bool,
    /// Session lock this session owns, so a clean exit can remove it.
    current_lock_dir: Option<PathBuf>,
    /// Media copies made when a template was instantiated. A collected save
    /// folds them into the new project folder.
    template_instance: Option<PathBuf>,
    /// Autosaves offered by File → Recover, newest first.
    recover_list: Option<Vec<AutosaveEntry>>,
    /// The interrupted session that a recovered copy was just saved from.
    session_saved_as: Option<PathBuf>,
    /// Names this session's own autosave folder. Random, so no other window
    /// and no earlier session shares it.
    session: u64,
    /// Autosaves of the open project that this session wrote, oldest first.
    written: Vec<PathBuf>,
    /// The project file as this window last read or wrote it.
    seen_file: Option<FileStamp>,
    /// Plug-in values that file carries beside the saved states.
    values_in_file: Vec<PendingPluginValues>,
    /// The same for the newest autosave, and when that was last compared.
    values_in_autosave: Vec<PendingPluginValues>,
    /// What the running autosave will hold once it has been written.
    values_being_written: Vec<PendingPluginValues>,
    /// The crashed session this song was recovered from. Its lock stays until
    /// an autosave or a save holds the song again, so a second crash still
    /// offers it.
    recovered_from: Option<StaleSession>,
    values_compared: Instant,
    closing: Closing,
    /// The next start is still putting cut-off takes in their place.
    looking: Option<autosave_mpsc::Receiver<Vec<StaleSession>>>,
    /// Its rows came after the window was there to work in.
    looked_late: bool,
    /// The notes of takes that no file of the song holds yet.
    pub(super) takes: TakeNotes,
    /// When the open song was opened.
    opened: u64,
    /// A running take wants an autosave to start from, not before this time.
    take_autosave: Option<Instant>,
    /// The running autosave is the one a take wanted.
    autosaving_for_take: bool,
    /// Saves that were asked for and have not started.
    pub(super) saves: SaveList,
}

impl Default for RecoveryState {
    fn default() -> Self {
        Self {
            autosaved_revision: 0,
            last_autosave: Instant::now(),
            take_ended: false,
            autosave_job: None,
            state_root: default_state_root(),
            deferred_instance_cleanup: Vec::new(),
            pending_sessions: Vec::new(),
            show_sessions: false,
            current_lock_dir: None,
            template_instance: None,
            recover_list: None,
            session_saved_as: None,
            session: new_session_id(),
            written: Vec::new(),
            seen_file: None,
            values_in_file: Vec::new(),
            values_in_autosave: Vec::new(),
            values_being_written: Vec::new(),
            recovered_from: None,
            values_compared: Instant::now(),
            closing: Closing::No,
            looking: None,
            looked_late: false,
            takes: TakeNotes::default(),
            opened: unix_now(),
            take_autosave: None,
            autosaving_for_take: false,
            saves: SaveList::default(),
        }
    }
}

impl RecoveryState {
    pub(super) fn reset_for_project(&mut self, revision: u64) {
        if let Some(job) = &mut self.autosave_job {
            // Let the old write finish without applying it to the new history.
            job.revision = None;
        }
        self.autosaved_revision = revision;
        self.last_autosave = Instant::now();
        self.take_ended = false;
        self.session = new_session_id();
        self.written.clear();
        self.seen_file = None;
        self.values_in_file.clear();
        self.values_in_autosave.clear();
        self.recovered_from = None;
        self.closing = Closing::No;
        // The song that goes is saved, or the user gave up its edits.
        self.takes.forget_song();
        self.opened = unix_now();
        self.take_autosave = None;
        self.autosaving_for_take = false;
        self.saves = SaveList::default();
    }

    /// Folder holding every project's autosaves and session locks.
    pub(super) fn autosaves_root(&self) -> PathBuf {
        self.state_root
            .clone()
            .unwrap_or_else(|| {
                // A test that sets no root must not reach the real profile.
                if cfg!(test) {
                    let own = format!("rusty-test-state-{}", std::process::id());
                    return std::env::temp_dir().join(own);
                }
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_default()
                    .join(".local/share/rustie")
            })
            .join("autosaves")
    }

    /// Where the notes of running takes lie. Without an app state root none
    /// are written.
    pub(super) fn takes_folder(&self) -> Option<PathBuf> {
        Some(self.state_root.as_ref()?.join("takes"))
    }

    pub(super) fn opened(&self) -> u64 {
        self.opened
    }

    /// Have an autosave in `dir` that holds the song of `revision`.
    pub(super) fn want_autosave_for_take(&mut self, dir: &Path, revision: u64) {
        let held = self.autosaved_revision == revision
            && self
                .last_autosave_file()
                .is_some_and(|file| file.parent() == Some(dir));
        if !held {
            self.take_autosave = Some(Instant::now());
        }
    }

    pub(super) fn take_autosave_due(&self) -> bool {
        self.autosave_job.is_none() && self.take_autosave.is_some_and(|at| at <= Instant::now())
    }

    /// Claim `dir` as this window's session, giving up any other one. Without
    /// an app state root nothing is written.
    pub(super) fn claim_lock(
        &mut self,
        dir: PathBuf,
        project_name: &str,
        project_path: Option<&Path>,
    ) -> Result<(), String> {
        if self.state_root.is_none() {
            return Ok(());
        }
        if self
            .current_lock_dir
            .as_ref()
            .is_some_and(|current| *current != dir)
            && let Some(previous) = self.current_lock_dir.take()
            && lock_is_ours(&previous)
        {
            let _ = std::fs::remove_file(previous.join("session.lock"));
            remove_empty_session_folder(&previous);
        }
        // A lock someone else wrote (a live window, or a crashed one not yet
        // recovered or dismissed) is evidence, never ours to replace. The
        // recovery offer keeps working because that lock stays.
        if lock_is_foreign(&dir) {
            self.current_lock_dir = None;
            return Ok(());
        }
        // Writing waits for the disk, and the window with it, also when an
        // autosave ends during a take. A lock that says the same already stays.
        if self.current_lock_dir.as_ref() == Some(&dir)
            && read_session_lock(&dir).is_some_and(|lock| {
                lock.project == project_name && lock.path == lock_path(project_path)
            })
        {
            return Ok(());
        }
        write_session_lock(&dir, project_name, project_path)?;
        self.current_lock_dir = Some(dir);
        Ok(())
    }

    /// A clean shutdown releases only the lock this window wrote.
    pub(super) fn release_own_lock(&mut self) {
        if let Some(dir) = self.current_lock_dir.take()
            && lock_is_ours(&dir)
        {
            let _ = std::fs::remove_file(dir.join("session.lock"));
            remove_empty_session_folder(&dir);
        }
    }

    pub(super) fn poll_autosave_job(&mut self) -> AutosavePoll {
        let Some(job) = self.autosave_job.as_ref() else {
            return AutosavePoll::Idle;
        };
        let result = match job.rx.try_recv() {
            Ok(result) => result,
            Err(autosave_mpsc::TryRecvError::Disconnected) => {
                Err("background save stopped unexpectedly".into())
            }
            Err(autosave_mpsc::TryRecvError::Empty) => return AutosavePoll::Running,
        };
        let revision = job.revision;
        self.autosave_job = None;
        let Some(revision) = revision else {
            return AutosavePoll::Idle;
        };
        match result {
            Ok(path) => {
                self.written.push(path);
                self.autosaved_revision = revision;
                self.values_in_autosave = std::mem::take(&mut self.values_being_written);
                self.takes.autosave_ended(true);
                AutosavePoll::Saved
            }
            Err(error) => {
                self.takes.autosave_ended(false);
                if self.autosaving_for_take {
                    self.take_autosave = Some(Instant::now() + Duration::from_secs(60));
                }
                AutosavePoll::Failed(error)
            }
        }
    }

    pub(super) fn autosave_due(&self, revision: u64) -> AutosaveDue {
        if revision == self.autosaved_revision {
            AutosaveDue::Saved
        } else if self.autosave_interval_over() {
            AutosaveDue::Now
        } else {
            AutosaveDue::Wait
        }
    }

    /// Write `snapshot`, taken at `revision`, into `dir` on its own thread.
    pub(super) fn start_autosave(
        &mut self,
        snapshot: ProjectSnapshot,
        revision: u64,
        dir: PathBuf,
        keep: usize,
    ) {
        let (tx, rx) = autosave_mpsc::channel();
        self.autosave_job = Some(AutosaveJob {
            revision: Some(revision),
            rx,
        });
        self.last_autosave = Instant::now();
        self.take_ended = false;
        self.autosaving_for_take = self.take_autosave.take().is_some();
        self.takes.autosave_begins();
        std::thread::spawn(move || {
            // Compact JSON: autosaves are for recovery, not for reading.
            let result = (|| {
                let mut project = snapshot.to_project();
                if crate::project_media::impulse_paths(&project)
                    .next()
                    .is_none()
                {
                    return snapshot
                        .to_json(false)
                        .and_then(|data| write_autosave(&dir, &data, unix_now(), keep));
                }
                std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
                let autosave = dir.join("autosave.rusty");
                let mut manifest = crate::project_media::read_manifest(&autosave)?;
                crate::project_media::collect_required_impulses(
                    &mut project,
                    &autosave,
                    &mut manifest,
                )?;
                crate::project_media::rewrite_project_references(
                    &mut project,
                    &autosave,
                    &HashMap::new(),
                )?;
                crate::project_media::ensure_portable_impulses(&project)?;
                let data = ProjectSnapshot::new(&project).to_json(false)?;
                crate::project_media::write_manifest_atomic(&autosave, &manifest)?;
                write_autosave(&dir, &data, unix_now(), keep)
            })();
            let _ = tx.send(result);
        });
    }

    /// Wait for the running autosave, if any, and return the file it wrote.
    pub(super) fn wait_for_autosave(&mut self, limit: Duration) -> Option<PathBuf> {
        let job = self.autosave_job.take()?;
        let path = job.rx.recv_timeout(limit).ok().and_then(Result::ok);
        self.takes.autosave_ended(path.is_some());
        let path = path?;
        if job.revision.is_some() {
            self.written.push(path.clone());
        }
        Some(path)
    }

    /// The newest autosave this session wrote for the open project.
    pub(super) fn last_autosave_file(&self) -> Option<PathBuf> {
        self.written.last().filter(|path| path.is_file()).cloned()
    }

    /// The user gave this session's edits up: delete what it autosaved.
    pub(super) fn forget_autosaves(&mut self, limit: Duration) {
        // A running one would appear after the clean-up.
        let _ = self.wait_for_autosave(limit);
        for path in self.written.drain(..) {
            let _ = std::fs::remove_file(path);
        }
        let own = self.session_dir();
        if !lock_is_foreign(&own) {
            let _ = std::fs::remove_dir_all(own);
        }
    }

    /// This session's own autosave folder.
    pub(super) fn session_dir(&self) -> PathBuf {
        self.autosaves_root()
            .join(format!("{SESSION_FOLDER}{:016x}", self.session))
    }

    /// Whether another running window has the project at `path` open to write.
    pub(super) fn open_elsewhere(&self, path: &Path) -> bool {
        if self.state_root.is_none() {
            return false;
        }
        let Ok(wanted) = std::fs::canonicalize(path) else {
            return false;
        };
        std::fs::read_dir(self.autosaves_root())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|folder| read_session_lock(&folder.path()))
            .any(|lock| {
                lock.pid != std::process::id()
                    && lock.path.as_ref().is_some_and(|held| {
                        std::fs::canonicalize(held).is_ok_and(|held| held == wanted)
                    })
                    && lock_is_live(&lock)
            })
    }

    pub(super) fn seen_file(&self) -> Option<FileStamp> {
        self.seen_file
    }

    pub(super) fn file_seen(&mut self, stamp: Option<FileStamp>) {
        self.seen_file = stamp;
    }

    pub(super) fn values_in_file(&self) -> &[PendingPluginValues] {
        &self.values_in_file
    }

    /// The project file now carries `values`, and so does every later autosave.
    pub(super) fn set_values_in_file(&mut self, values: Vec<PendingPluginValues>) {
        self.values_in_autosave.clone_from(&values);
        self.values_in_file = values;
    }

    pub(super) fn values_in_autosave(&self) -> &[PendingPluginValues] {
        &self.values_in_autosave
    }

    pub(super) fn set_values_being_written(&mut self, values: Vec<PendingPluginValues>) {
        self.values_being_written = values;
    }

    pub(super) fn set_recovered_from(&mut self, session: StaleSession) {
        self.recovered_from = Some(session);
    }

    pub(super) fn take_recovered_from(&mut self) -> Option<StaleSession> {
        self.recovered_from.take()
    }

    /// True every few seconds: a turned plug-in knob changes no history
    /// revision, so the values themselves have to be compared.
    pub(super) fn compare_values_now(&mut self) -> bool {
        let due = self.values_compared.elapsed() >= Duration::from_secs(5);
        if due {
            self.values_compared = Instant::now();
        }
        due
    }

    /// An autosave may run again.
    pub(super) fn autosave_interval_over(&self) -> bool {
        self.take_ended || self.last_autosave.elapsed() >= Duration::from_secs(60)
    }

    /// A take of any kind left the recorder. Its sound cannot be played again,
    /// so it is not left without a copy until the next minute is over.
    pub(super) fn note_take_ended(&mut self) {
        self.take_ended = true;
    }

    pub(super) fn take_ended(&self) -> bool {
        self.take_ended
    }

    /// The take that ended brought nothing that an autosave lacks.
    pub(super) fn settle_ended_take(&mut self) {
        self.take_ended = false;
    }

    /// No autosave holds the open song, whatever its revision.
    pub(super) fn forget_autosaved_revision(&mut self) {
        self.autosaved_revision = u64::MAX;
    }

    pub(super) fn closing(&self) -> Closing {
        self.closing
    }

    pub(super) fn set_closing(&mut self, closing: Closing) {
        self.closing = closing;
    }

    pub(super) fn has_template_instance(&self) -> bool {
        self.template_instance.is_some()
    }

    pub(super) fn set_template_instance(&mut self, dir: PathBuf) {
        self.template_instance = Some(dir);
    }

    /// An autosave may still play audio copied for a template. Stop owning
    /// that folder; the start-up sweep removes it once no autosave needs it.
    pub(super) fn keep_instance_used_by(&mut self, autosave: &Path) {
        if let Some(dir) = &self.template_instance
            && project_file_media(autosave)
                .iter()
                .any(|used| used.starts_with(dir))
        {
            self.template_instance = None;
        }
    }

    /// Delete the media copies made for an instantiated template once nothing
    /// can need them: the project was never saved, or its saved file exists
    /// and does not mention the folder (every save of such a project collects
    /// its media, so a healthy saved file never does). When that cannot be
    /// shown the folder is kept and a later start-up sweep removes it after
    /// this process is gone.
    pub(super) fn discard_template_instance(
        &mut self,
        project_path: Option<&Path>,
        save_running: bool,
    ) {
        let Some(dir) = self.template_instance.take() else {
            return;
        };
        let safe = match project_path {
            None => true,
            Some(saved) => saved_file_is_independent_of(saved, &dir),
        };
        if !safe {
            return;
        }
        if save_running {
            // A collecting save may still be copying out of this folder.
            self.deferred_instance_cleanup.push(dir);
        } else {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// Run cleanups that waited for a save to finish.
    pub(super) fn flush_deferred_instance_cleanup(&mut self, save_running: bool) {
        if !save_running {
            for dir in self.deferred_instance_cleanup.drain(..) {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    pub(super) fn recover_list(&self) -> Option<&[AutosaveEntry]> {
        self.recover_list.as_deref()
    }

    pub(super) fn offer_autosaves(&mut self, list: Vec<AutosaveEntry>) {
        self.recover_list = Some(list);
    }

    pub(super) fn close_recover_list(&mut self) {
        self.recover_list = None;
    }

    /// Startup: list sessions whose lock this window does not own. A live
    /// writer is only offered read-only access; a dead owner can be recovered.
    pub(super) fn refresh_sessions(&mut self) {
        if self.state_root.is_none() {
            return;
        }
        let root = self.autosaves_root();
        let noted = self.takes_folder().filter(|takes| {
            fs::read_dir(takes).is_ok_and(|mut notes| {
                notes.any(|note| {
                    note.is_ok_and(|note| note.path().extension().is_some_and(|e| e == "json"))
                })
            })
        });
        let Some(takes) = noted else {
            self.show_rows(scan_sessions(&root));
            return;
        };
        // Before this window takes a lock of its own.
        let restored = restore_session_locks(&root, &takes);
        let (tx, rx) = autosave_mpsc::channel();
        self.looking = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(look_for_sessions(&root, &takes, restored));
        });
    }

    fn show_rows(&mut self, sessions: Vec<StaleSession>) {
        self.show_sessions = !sessions.is_empty();
        self.pending_sessions = sessions;
    }

    /// Show the rows once the takes are in their place. True until then.
    pub(super) fn still_looking(&mut self) -> bool {
        let Some(rows) = &self.looking else {
            return false;
        };
        match rows.try_recv() {
            Err(autosave_mpsc::TryRecvError::Empty) => return true,
            Ok(sessions) => {
                self.looked_late = true;
                self.show_rows(sessions);
            }
            Err(autosave_mpsc::TryRecvError::Disconnected) => {
                self.show_rows(scan_sessions(&self.autosaves_root()));
            }
        }
        self.looking = None;
        false
    }

    pub(super) fn looked_late(&self) -> bool {
        self.looked_late
    }

    pub(super) fn sessions(&self) -> &[StaleSession] {
        &self.pending_sessions
    }

    /// Whether the start-up recovery window was asked for and not yet closed.
    pub(super) fn sessions_open(&self) -> bool {
        self.show_sessions
    }

    /// Drop the offer for this run. Its files are not touched.
    pub(super) fn remove_session(&mut self, index: usize) {
        self.pending_sessions.remove(index);
    }

    pub(super) fn close_sessions(&mut self) {
        self.show_sessions = false;
    }

    pub(super) fn note_session_saved_as(&mut self, dir: PathBuf) {
        self.session_saved_as = Some(dir);
    }

    pub(super) fn take_session_saved_as(&mut self) -> Option<PathBuf> {
        self.session_saved_as.take()
    }
}

/// What tests outside this module set up or look at.
#[cfg(test)]
impl RecoveryState {
    pub(super) fn state_root(&self) -> Option<&Path> {
        self.state_root.as_deref()
    }
    pub(super) fn set_state_root(&mut self, root: PathBuf) {
        self.state_root = Some(root);
    }
    pub(super) fn autosaved_revision(&self) -> u64 {
        self.autosaved_revision
    }
    pub(super) fn restart_autosave_clock(&mut self) {
        self.last_autosave = Instant::now();
    }
    pub(super) fn autosave_job(&self) -> Option<&AutosaveJob> {
        self.autosave_job.as_ref()
    }
    pub(super) fn set_autosave_job(&mut self, job: AutosaveJob) {
        self.autosave_job = Some(job);
    }
    pub(super) fn template_instance(&self) -> Option<&PathBuf> {
        self.template_instance.as_ref()
    }
    pub(super) fn deferred_instance_cleanup(&self) -> &[PathBuf] {
        &self.deferred_instance_cleanup
    }
    pub(super) fn sessions_mut(&mut self) -> &mut Vec<StaleSession> {
        &mut self.pending_sessions
    }
    pub(super) fn open_sessions(&mut self) {
        self.show_sessions = true;
    }
}

#[cfg(test)]
#[path = "studio_recovery_tests.rs"]
mod tests;
