// SPDX-License-Identifier: GPL-3.0-or-later
// What protects unsaved work: the autosave clock and job, this window's
// session lock, the recovery offers and the media copied for a template.

use super::*;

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

pub(super) struct RecoveryState {
    /// History revision last written to an autosave.
    autosaved_revision: u64,
    last_autosave: Instant,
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
}

impl Default for RecoveryState {
    fn default() -> Self {
        Self {
            autosaved_revision: 0,
            last_autosave: Instant::now(),
            autosave_job: None,
            state_root: default_state_root(),
            deferred_instance_cleanup: Vec::new(),
            pending_sessions: Vec::new(),
            show_sessions: false,
            current_lock_dir: None,
            template_instance: None,
            recover_list: None,
            session_saved_as: None,
        }
    }
}

impl RecoveryState {
    /// A project was installed at `revision`. The lock, the recovery offers
    /// and pending cleanups belong to the window, so they stay.
    pub(super) fn reset_for_project(&mut self, revision: u64) {
        if let Some(job) = &mut self.autosave_job {
            // Let the old write finish without applying it to the new history.
            job.revision = None;
        }
        self.autosaved_revision = revision;
        self.last_autosave = Instant::now();
    }

    /// Folder holding every project's autosaves and session locks.
    pub(super) fn autosaves_root(&self) -> PathBuf {
        self.state_root
            .clone()
            .unwrap_or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_default()
                    .join(".local/share/rustie")
            })
            .join("autosaves")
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
        }
        // A lock someone else wrote (a live window, or a crashed one not yet
        // recovered or dismissed) is evidence, never ours to replace. The
        // recovery offer keeps working because that lock stays.
        if lock_is_foreign(&dir) {
            self.current_lock_dir = None;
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
        }
    }

    /// Collect the running autosave's result, if it has one.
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
            Ok(_) => {
                self.autosaved_revision = revision;
                AutosavePoll::Saved
            }
            Err(error) => AutosavePoll::Failed(error),
        }
    }

    pub(super) fn autosave_due(&self, revision: u64) -> AutosaveDue {
        if revision == self.autosaved_revision {
            AutosaveDue::Saved
        } else if self.last_autosave.elapsed() < Duration::from_secs(60) {
            AutosaveDue::Wait
        } else {
            AutosaveDue::Now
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
        self.autosave_job.take()?.rx.recv_timeout(limit).ok()?.ok()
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
        self.pending_sessions = scan_sessions(&root);
        self.show_sessions = !self.pending_sessions.is_empty();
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
