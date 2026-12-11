// SPDX-License-Identifier: GPL-3.0-or-later
// Durable project saves and recoverable background snapshots. No project
// or audio data is overwritten until a complete temporary file is synced.
use std::io::Write;
use std::hash::{Hash,Hasher};
use std::sync::mpsc as autosave_mpsc;
use std::time::Instant;

fn atomic_save_project(path:&Path, bytes:&[u8])->Result<(),String> {
    let Some(dir)=path.parent() else {return Err("Project path has no parent directory".into())};
    let timestamp=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_err(|e|e.to_string())?.as_nanos();
    let filename=path.file_name().unwrap_or_default().to_string_lossy();
    let tmp=dir.join(format!(".{filename}.{}.{}.tmp",std::process::id(),timestamp));
    let result=(||->Result<(),String>{
        let mut file=std::fs::OpenOptions::new()
            .write(true).create_new(true).open(&tmp)
            .map_err(|e|format!("Create save tempfile {}: {e}",tmp.display()))?;
        file.write_all(bytes).map_err(|e|format!("Write save tempfile: {e}"))?;
        file.sync_all().map_err(|e|format!("Sync save tempfile: {e}"))?;
        drop(file);
        std::fs::rename(&tmp,path).map_err(|e|format!("Commit project save: {e}"))?;
        Ok(())
    })();
    if result.is_err(){let _=std::fs::remove_file(&tmp);}
    result
}

/// How many autosaves each project keeps unless Settings > GENERAL says
/// otherwise.
const AUTOSAVE_KEEP_DEFAULT: usize = 5;

/// A save running on a background thread.
struct SaveJob {
    path: PathBuf,
    revision: u64,
    started: Instant,
    rx: autosave_mpsc::Receiver<Result<SaveResult, String>>,
}

struct SaveResult {
    project_bytes: usize,
    copied_files: usize,
    copied_bytes: u64,
    assets_count: usize,
    assets_bytes: u64,
    collected: bool,
    manifest_warning: Option<String>,
    /// Sources that existed but could not be read consistently. The save kept
    /// their recorded identity and reported them like a missing file.
    skipped_media: Vec<String>,
}

/// A pending autosave. Its revision may belong to a project that has since closed.
struct AutosaveJob {
    revision: Option<u64>,
    rx: autosave_mpsc::Receiver<Result<PathBuf, String>>,
}

/// One autosave offered by File → Recover.
#[derive(Clone, Debug, PartialEq)]
struct AutosaveEntry {
    path: PathBuf,
    /// Seconds since the Unix epoch when it was written.
    written: u64,
    bytes: u64,
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// "just now", "4 min ago", "3 h ago", "2 days ago".
fn age_label(written: u64, now: u64) -> String {
    let age = now.saturating_sub(written);
    match age {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", age / 60),
        3600..=86_399 => format!("{} h ago", age / 3600),
        _ => format!("{} days ago", age / 86_400),
    }
}

/// Timestamped Rusty autosaves in `dir`, newest first.
fn list_autosaves(dir: &Path) -> Vec<AutosaveEntry> {
    let mut list: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|item| {
            if !item.file_type().ok()?.is_file() {
                return None;
            }
            let written = item
                .file_name()
                .to_str()?
                .strip_prefix("autosave-")?
                .strip_suffix(".rusty")?
                .parse()
                .ok()?;
            Some(AutosaveEntry {
                path: item.path(),
                written,
                bytes: item.metadata().ok()?.len(),
            })
        })
        .collect();
    list.sort_by_key(|entry| std::cmp::Reverse(entry.written));
    list
}

/// Delete all but the newest `keep` autosaves in `dir`.
fn rotate_autosaves(dir: &Path, keep: usize) {
    for old in list_autosaves(dir).into_iter().skip(keep) {
        let _ = std::fs::remove_file(old.path);
    }
}

/// Write a fresh timestamped autosave into `dir` and rotate. Runs on the
/// autosave thread.
fn write_autosave(dir: &Path, bytes: &[u8], now: u64, keep: usize) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut path = dir.join(format!("autosave-{now}.rusty"));
    let mut bump = now;
    while path.exists() {
        bump += 1;
        path = dir.join(format!("autosave-{bump}.rusty"));
    }
    atomic_save_project(&path, bytes)?;
    rotate_autosaves(dir, keep);
    Ok(path)
}

impl Studio {
    /// Folder holding this project's rotating autosaves.
    fn autosave_dir(&self) -> PathBuf {
        let base = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join(".local/share/rustie/autosaves");
        let name = self
            .project
            .name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(28)
            .collect::<String>();
        let name = if name.is_empty() { "Untitled" } else { &name };
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.project_path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| self.project.name.clone())
            .hash(&mut hasher);
        base.join(format!("{name}-{:016x}", hasher.finish()))
    }

    #[cfg(test)]
    fn start_save(&mut self, path: PathBuf) {
        self.start_save_with_media(path, false);
    }

    /// Save on a background thread from a shared snapshot. The UI thread
    /// only brings the snapshot up to date (changed tracks are copied).
    fn start_save_with_media(&mut self, path: PathBuf, collect_media: bool) {
        if let (Some(reason), Some(original)) = (&self.read_only, &self.project_path)
            && (path == *original
                || fs::canonicalize(original).is_ok_and(|original| {
                    fs::canonicalize(&path).is_ok_and(|destination| destination == original)
                }))
        {
            self.error = Some(format!("{reason} Save did not overwrite it."));
            return;
        }
        let snapshot = self.history.snapshot(&mut self.project);
        // Save As may move to a folder without a manifest. Carry the current
        // project's identity so a still-missing file keeps its checksum.
        let carried = self
            .project_path
            .as_ref()
            .filter(|current| *current != &path)
            .and_then(|current| {
                crate::project_media::read_manifest(current)
                    .ok()
                    .map(|manifest| {
                        crate::project_media::manifest_with_absolute_paths(&manifest, current)
                    })
            });
        let (tx, rx) = autosave_mpsc::channel();
        let target = path.clone();
        std::thread::spawn(move || {
            let result = std::path::absolute(&target)
                .map_err(|error| format!("Resolve save path: {error}"))
                .and_then(|path| {
                    let directory = path.parent().expect("save path has a file name");
                    std::fs::create_dir_all(directory)
                        .map_err(|error| format!("Create project folder: {error}"))?;
                    if path.file_stem() == directory.file_name() {
                        // Project-folder layout: keep a place for local backups.
                        let _ = std::fs::create_dir_all(directory.join("backups"));
                    }
                    let mut project = snapshot.to_project();
                    // A foreign or damaged manifest must not block the project
                    // save. Leave it untouched and save without publishing.
                    let (mut previous, manifest_ok, manifest_warning) =
                        match crate::project_media::read_manifest(&target) {
                            Ok(manifest) => (manifest, true, None),
                            Err(error) => (
                                crate::project_media::MediaManifest::default(),
                                false,
                                Some(error),
                            ),
                        };
                    if let Some(mut carried) = carried {
                        for asset in carried.assets.drain(..) {
                            if !previous
                                .assets
                                .iter()
                                .any(|existing| existing.path == asset.path)
                            {
                                previous.assets.push(asset);
                            }
                        }
                    }
                    let sources = crate::project_media::referenced_paths(&project);
                    let (manifest, rewrites, copied_files, copied_bytes, skipped_media) =
                        if collect_media {
                            let collected = crate::project_media::collect_into_project(
                                &target,
                                &sources,
                                &previous,
                                || false,
                            )?;
                            (
                                collected.manifest,
                                collected.rewritten_sources,
                                collected.copied_files,
                                collected.copied_bytes,
                                collected
                                    .skipped
                                    .into_iter()
                                    .map(|skipped| {
                                        format!("{}: {}", skipped.path.display(), skipped.reason)
                                    })
                                    .collect(),
                            )
                        } else {
                            let (manifest, rewrites, skipped) =
                                crate::project_media::manifest_for_project(
                                    &target, &sources, &previous,
                                )?;
                            (
                                manifest,
                                rewrites,
                                0,
                                0,
                                skipped
                                    .into_iter()
                                    .map(|skipped| {
                                        format!("{}: {}", skipped.path.display(), skipped.reason)
                                    })
                                    .collect(),
                            )
                        };
                    let assets_count = manifest.assets.len();
                    let assets_bytes = manifest
                        .assets
                        .iter()
                        .map(|asset| asset.size_bytes)
                        .sum();
                    crate::project_media::rewrite_project_references(
                        &mut project,
                        &target,
                        &rewrites,
                    )?;
                    let mut portable_snapshot = ProjectSnapshot::new(&project);
                    portable_snapshot.relativize_frozen_renders(directory);
                    let bytes = portable_snapshot
                        .to_json(true)
                        .map_err(|error| format!("Serialize project: {error}"))?;
                    // The manifest is a safe superset of the old one; the
                    // atomically replaced project remains the commit point.
                    if manifest_ok {
                        crate::project_media::write_manifest_atomic(&target, &manifest)?;
                    }
                    atomic_save_project(&target, &bytes)?;
                    Ok(SaveResult {
                        project_bytes: bytes.len(),
                        copied_files,
                        copied_bytes,
                        assets_count,
                        assets_bytes,
                        collected: collect_media,
                        manifest_warning,
                        skipped_media,
                    })
                });
            let _ = tx.send(result);
        });
        self.status = format!("Saving {}…", path.display());
        self.save_job = Some(SaveJob { path, revision: self.history.revision(),
            started: Instant::now(), rx });
    }

    fn finish_save(&mut self, job: SaveJob, result: Result<SaveResult, String>) {
        match result {
            Ok(result) => {
                if self.project_path.as_ref() != Some(&job.path) { self.read_only = None; }
                self.project_path = Some(job.path.clone());
                self.status = if result.collected {
                    format!(
                        "Saved {} · collected {} asset(s), {} KB; copied {} file(s), {} KB ({} ms)",
                        job.path.display(),
                        result.assets_count,
                        result.assets_bytes.div_ceil(1024),
                        result.copied_files,
                        result.copied_bytes.div_ceil(1024),
                        job.started.elapsed().as_millis()
                    )
                } else {
                    format!("Saved {} ({} KB, {} ms)", job.path.display(),
                        result.project_bytes.div_ceil(1024), job.started.elapsed().as_millis())
                };
                let mut save_warnings = Vec::new();
                if let Some(warning) = &result.manifest_warning {
                    save_warnings.push(format!(
                        "Project saved, but its media manifest was left untouched: {warning}"
                    ));
                }
                if !result.skipped_media.is_empty() {
                    save_warnings.push(format!(
                        "Project saved; {} media file(s) could not be read and kept their last identity: {}",
                        result.skipped_media.len(),
                        result.skipped_media.join("; ")
                    ));
                }
                if !save_warnings.is_empty() {
                    self.error = Some(save_warnings.join(" "));
                }
                // Edits made while the thread wrote stay unsaved.
                if self.history.revision() == job.revision { self.dirty = false; }
            }
            Err(error) => {
                self.status = "Operation failed".into();
                self.error = Some(error);
            }
        }
    }

    fn poll_save(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.save_job else { return };
        match job.rx.try_recv() {
            Ok(result) => {
                let job = self.save_job.take().expect("checked above");
                self.finish_save(job, result);
            }
            Err(autosave_mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(30)),
            Err(autosave_mpsc::TryRecvError::Disconnected) => {
                self.save_job = None;
                self.error = Some("Save stopped unexpectedly; the previous file is unchanged".into());
            }
        }
    }

    /// Block until a running save finishes (quit, tests).
    fn wait_for_save(&mut self) {
        let Some(job) = self.save_job.take() else { return };
        let result = job.rx.recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|_| Err("Save did not finish".into()));
        self.finish_save(job, result);
    }

    fn poll_autosave(&mut self, ctx: &egui::Context) {
        if let Some(job) = self.autosave_job.as_ref() {
            let result = match job.rx.try_recv() {
                Ok(result) => result,
                Err(autosave_mpsc::TryRecvError::Disconnected) => {
                    Err("background save stopped unexpectedly".into())
                }
                Err(autosave_mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(50));
                    return;
                }
            };
            let revision = job.revision;
            self.autosave_job = None;
            if let Some(revision) = revision {
                match result {
                    Ok(_) => self.autosaved_revision = revision,
                    Err(err) => self.error = Some(format!("Autosave warning: {err}")),
                }
            }
        }
        if !self.dirty || self.recorder.is_some() {
            return;
        }
        let revision = self.history.revision();
        if revision == self.autosaved_revision {
            return;
        }
        if self.last_autosave.elapsed() < Duration::from_secs(60) {
            ctx.request_repaint_after(Duration::from_secs(5));
            return;
        }
        let snapshot = self.history.snapshot(&mut self.project);
        let dir = self.autosave_dir();
        let keep = self.settings.autosave_keep;
        let (tx, rx) = autosave_mpsc::channel();
        self.autosave_job = Some(AutosaveJob {
            revision: Some(self.history.revision()),
            rx,
        });
        self.last_autosave = Instant::now();
        std::thread::spawn(move || {
            // Compact JSON: autosaves are for recovery, not for reading.
            let result = snapshot
                .to_json(false)
                .and_then(|data| write_autosave(&dir, &data, unix_now(), keep));
            let _ = tx.send(result);
        });
        ctx.request_repaint_after(Duration::from_millis(50));
    }

    /// File → Recover: list this project's autosaves to choose from.
    fn recover_autosave(&mut self){
        let list=list_autosaves(&self.autosave_dir());
        if list.is_empty(){
            self.error=Some("No autosave found for the current project".into());return;
        }
        self.recover_list=Some(list);
    }

    fn recover_from(&mut self, path: PathBuf) {
        self.load_project_path(path.clone());
        if self.error.is_none(){
            self.project_path=None; // Save As, don't overwrite recovery file accidentally.
            self.dirty=true;
            self.status=format!("Recovered {}; use Save As to keep it",path.display());
        }
    }

    fn recover_window(&mut self, ctx: &egui::Context) {
        let Some(list) = self.recover_list.clone() else { return };
        let mut open = true;
        let mut chosen = None;
        let now = unix_now();
        egui::Window::new("RECOVER AUTOSAVE").open(&mut open).collapsible(false)
            .resizable(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
                ui.label(egui::RichText::new("Newest first. Opening one keeps it unsaved, so use Save As to keep it.")
                    .font(eg_mono(10.0)).color(EG_ASH));
                ui.add_space(6.0);
                for (index, entry) in list.iter().enumerate() {
                    let text = format!("{}  ·  {} KB{}", age_label(entry.written, now),
                        entry.bytes.div_ceil(1024), if index == 0 { "  ·  NEWEST" } else { "" });
                    if ui.button(text).on_hover_text(entry.path.display().to_string()).clicked() {
                        chosen = Some(entry.path.clone());
                    }
                }
            });
        if let Some(path) = chosen {
            self.recover_list = None;
            self.recover_from(path);
        } else if !open {
            self.recover_list = None;
        }
    }

    fn collect_all_and_save(&mut self) {
        if self.recorder.is_some() {
            self.error = Some("Finish the WAV take before collecting project media.".into());
            return;
        }
        if self.save_job.is_some() {
            self.status = "Still saving…".into();
            return;
        }
        let target = if self.read_only.is_some() || self.project_path.is_none() {
            let Some(chosen) = Self::pick_path(true, false) else { return };
            match project_folder_target(&chosen) {
                Ok(target) => target,
                Err(error) => {
                    self.error = Some(error);
                    return;
                }
            }
        } else {
            self.project_path.clone().expect("checked above")
        };
        if let Err(error) = self.ensure_safe_save_target(&target) {
            self.error = Some(error);
            return;
        }
        self.capture_live_plugin_states(None);
        self.start_save_with_media(target, true);
    }

    fn ensure_safe_save_target(&self, path: &Path) -> Result<(), String> {
        if !crate::is_native_project_path(path) {
            return Err("Save Rusty projects with the .rusty extension.".into());
        }
        let same_current = self.project_path.as_ref().is_some_and(|current| {
            current == path
                || std::fs::canonicalize(current)
                    .ok()
                    .zip(std::fs::canonicalize(path).ok())
                    .is_some_and(|(current, target)| current == target)
        });
        if path.exists() && !same_current {
            return Err(format!(
                "Destination already contains a project: {}. Choose a new project folder.",
                path.display()
            ));
        }
        Ok(())
    }
}

fn project_folder_target(chosen: &Path) -> Result<PathBuf, String> {
    if !crate::is_native_project_path(chosen) {
        return Err("Save Rusty projects with the .rusty extension.".into());
    }
    let parent = chosen
        .parent()
        .ok_or_else(|| "Project path has no parent directory".to_owned())?;
    let filename = chosen
        .file_name()
        .ok_or_else(|| "Project path has no file name".to_owned())?;
    let stem = chosen
        .file_stem()
        .ok_or_else(|| "Project path has no project name".to_owned())?;
    let already_in_project_folder = parent.file_name() == Some(stem);
    let directory = if already_in_project_folder {
        parent.to_path_buf()
    } else {
        parent.join(stem)
    };
    Ok(directory.join(filename))
}

fn ask_copy_media_into_project() -> bool {
    std::process::Command::new("zenity")
        .args([
            "--question",
            "--title=Save Rusty project",
            "--text=Copy referenced media into this project's media folder?",
            "--ok-label=Copy media",
            "--cancel-label=Keep external links",
        ])
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(test)]
mod persistence_tests {
    use super::*;
    #[test]
    fn autosave_marks_only_success_and_ignores_a_previous_project() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.dirty = true;
        studio.last_autosave = Instant::now();
        let ctx = egui::Context::default();

        let (tx, rx) = autosave_mpsc::channel();
        tx.send(Err("disk full".into())).unwrap();
        studio.autosave_job = Some(AutosaveJob { revision: Some(7), rx });
        studio.poll_autosave(&ctx);
        assert_eq!(studio.autosaved_revision, 0);
        assert!(studio.autosave_job.is_none());
        assert!(studio.error.as_deref().unwrap().contains("disk full"));

        let (tx, rx) = autosave_mpsc::channel();
        drop(tx);
        studio.autosave_job = Some(AutosaveJob { revision: Some(7), rx });
        studio.poll_autosave(&ctx);
        assert_eq!(studio.autosaved_revision, 0);
        assert!(studio.autosave_job.is_none());
        assert!(studio.error.as_deref().unwrap().contains("stopped unexpectedly"));

        let (tx, rx) = autosave_mpsc::channel();
        tx.send(Ok(PathBuf::from("autosave.rusty"))).unwrap();
        studio.autosave_job = Some(AutosaveJob { revision: Some(7), rx });
        studio.poll_autosave(&ctx);
        assert_eq!(studio.autosaved_revision, 7);

        let (tx, rx) = autosave_mpsc::channel();
        studio.autosave_job = Some(AutosaveJob { revision: Some(8), rx });
        let mut project = studio.project.clone();
        project.name = "Next song".into();
        studio.install_project(
            PathBuf::from("next.rusty"),
            project,
            HashMap::new(),
            Vec::new(),
        );
        assert!(studio.autosave_job.as_ref().unwrap().revision.is_none());
        tx.send(Ok(PathBuf::from("old-song.rusty"))).unwrap();
        studio.poll_autosave(&ctx);
        assert_eq!(studio.autosaved_revision, studio.history.revision());
        assert!(studio.autosave_job.is_none());
    }

    #[test]
    fn native_project_open_and_save_keep_existing_data_on_invalid_paths() {
        let dir = std::env::temp_dir().join(format!("rusty-persistence-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.name = "Safe project".into();
        let path = dir.join("song.rusty");
        studio.project_path = Some(path.clone());
        studio.dirty = true;
        studio.save_project(false);
        studio.wait_for_save();
        assert!(studio.error.is_none(), "{:?}", studio.error);

        let corrupt = dir.join("corrupt.rusty");
        std::fs::write(&corrupt, b"{").unwrap();
        studio.load_project_path(corrupt);
        assert!(studio.error.is_some());
        assert_eq!(studio.project.name, "Safe project");
        assert_eq!(studio.project_path.as_ref(), Some(&path));

        let legacy = dir.join("old.slate.json");
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&legacy, &bytes).unwrap();
        studio.load_project_path(legacy.clone());
        assert!(studio.error.as_deref().unwrap().contains(".rusty extension"));
        assert_eq!(studio.project_path.as_ref(), Some(&path));
        studio.project_path = Some(legacy.clone());
        studio.project.name = "Do not overwrite".into();
        studio.save_project(false);
        assert!(studio.error.as_deref().unwrap().contains(".rusty extension"));
        assert!(studio.save_job.is_none());
        assert_eq!(std::fs::read(&legacy).unwrap(), bytes);

        studio.load_project_path(path);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.project.name, "Safe project");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn atomic_save_preserves_complete_file_and_leaves_no_temps(){
        let base=std::env::temp_dir().join(format!("rustie-atomic-save-{}",std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let dest=base.join("recording-project.rusty");
        std::fs::write(&dest,b"{old}").unwrap();
        let next=b"{\"project\":\"new\",\"tracks\":[1,2,3]}";
        atomic_save_project(&dest,next).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(),next);
        assert_eq!(std::fs::read_dir(&base).unwrap().count(),1);
        let _=std::fs::remove_file(dest);
        let _=std::fs::remove_dir(base);
    }

    #[test]
    fn save_as_uses_a_project_folder_unless_already_inside_it() {
        assert_eq!(
            project_folder_target(Path::new("/music/Song.rusty")).unwrap(),
            PathBuf::from("/music/Song/Song.rusty")
        );
        assert_eq!(
            project_folder_target(Path::new("/music/Song/Song.rusty")).unwrap(),
            PathBuf::from("/music/Song/Song.rusty")
        );
        assert!(project_folder_target(Path::new("/music/Song.slate.json")).is_err());
    }

    fn media_test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rusty-220-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_media_take(path: &Path, sample: f32) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut wav = hound::WavWriter::create(
            path,
            hound::WavSpec {
                channels: 2,
                sample_rate: 48_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        for _ in 0..512 {
            wav.write_sample(sample).unwrap();
            wav.write_sample(-sample).unwrap();
        }
        wav.finalize().unwrap();
    }

    fn media_track(id: u64, clip_id: u64, source: PathBuf) -> Track {
        let mut track = Track::new(id, "Audio", TrackKind::Audio);
        track.clips.push(Clip {
            id: clip_id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Audio(AudioClip::new(source)),
            scale_override: None,
            take_id: None,
            groove: None,
            color: None,
        });
        track
    }

    #[test]
    fn collect_all_and_save_copies_media_and_matches_export_after_reopen() {
        let dir = media_test_dir("collect");
        let source = dir.join("Samples/take.wav");
        write_media_take(&source, 0.25);
        let original = std::fs::read(&source).unwrap();
        let project_dir = dir.join("Song");
        std::fs::create_dir_all(&project_dir).unwrap();
        let project_file = project_dir.join("Song.rusty");

        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Song", daw_core::time::Tempo::default());
        studio
            .project
            .tracks
            .push(media_track(1, 2, source.clone()));
        studio.project_path = Some(project_file.clone());
        studio.dirty = true;
        studio.decode_cached(&source).unwrap();
        let before = dir.join("before.wav");
        let graph = studio.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &ArrangementSchedule::default(), 512, &before, 48_000)
            .unwrap();

        studio.start_save_with_media(project_file.clone(), true);
        studio.wait_for_save();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(
            std::fs::read(&source).unwrap(),
            original,
            "collect changed the external source"
        );
        let collected = project_dir.join("media/take.wav");
        assert_eq!(std::fs::read(&collected).unwrap(), original);
        let saved = std::fs::read_to_string(&project_file).unwrap();
        assert!(saved.contains("media/take.wav"), "{saved}");
        assert!(
            !saved.contains(&source.to_string_lossy().to_string()),
            "{saved}"
        );
        let manifest = crate::project_media::read_manifest(&project_file).unwrap();
        assert_eq!(manifest.assets.len(), 1);
        assert!(!manifest.assets[0].path.is_absolute());

        let mut reopened = Studio::with_sample_rate(48_000);
        reopened.load_project_path(project_file.clone());
        assert!(reopened.error.is_none(), "{:?}", reopened.error);
        assert!(reopened.missing_media.is_empty());
        let after = dir.join("after.wav");
        let graph = reopened.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &ArrangementSchedule::default(), 512, &after, 48_000)
            .unwrap();
        assert_eq!(
            std::fs::read(&before).unwrap(),
            std::fs::read(&after).unwrap(),
            "export changed after collect and cold reopen"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn save_as_keeps_the_checksum_of_a_missing_file() {
        let dir = media_test_dir("saveas");
        let source = dir.join("external/take.wav");
        write_media_take(&source, 0.2);
        let old_dir = dir.join("Old");
        std::fs::create_dir_all(&old_dir).unwrap();
        let old_file = old_dir.join("Song.rusty");
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Song", daw_core::time::Tempo::default());
        studio
            .project
            .tracks
            .push(media_track(1, 2, source.clone()));
        studio.project_path = Some(old_file.clone());
        studio.dirty = true;
        studio.decode_cached(&source).unwrap();
        studio.start_save_with_media(old_file.clone(), false);
        studio.wait_for_save();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let expected = crate::project_media::read_manifest(&old_file)
            .unwrap()
            .assets[0]
            .clone();

        std::fs::remove_file(&source).unwrap();
        let new_dir = dir.join("New");
        let new_file = new_dir.join("Song.rusty");
        studio.start_save_with_media(new_file.clone(), false);
        studio.wait_for_save();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let carried = crate::project_media::read_manifest(&new_file).unwrap();
        assert_eq!(carried.assets.len(), 1);
        assert_eq!(carried.assets[0].path, source);
        assert_eq!(carried.assets[0].quick_xxh3, expected.quick_xxh3);
        assert_eq!(carried.assets[0].full_xxh3_128, expected.full_xxh3_128);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_foreign_manifest_does_not_block_the_project_save() {
        let dir = media_test_dir("foreign");
        let project_dir = dir.join("Song");
        std::fs::create_dir_all(&project_dir).unwrap();
        let project_file = project_dir.join("Song.rusty");
        let foreign = project_dir.join("manifest.json");
        std::fs::write(&foreign, b"another tool's manifest").unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Song", daw_core::time::Tempo::default());
        studio.project_path = Some(project_file.clone());
        studio.dirty = true;
        studio.start_save_with_media(project_file.clone(), false);
        studio.wait_for_save();
        assert!(project_file.exists());
        assert_eq!(std::fs::read(&foreign).unwrap(), b"another tool's manifest");
        assert!(
            studio
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("media manifest was left untouched"),
            "{:?}",
            studio.error
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_external_media_relinks_by_hash_or_skips_silently() {
        let dir = media_test_dir("relink");
        let source = dir.join("external/take.wav");
        write_media_take(&source, 0.3);
        let project_dir = dir.join("Song");
        std::fs::create_dir_all(&project_dir).unwrap();
        let project_file = project_dir.join("Song.rusty");

        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Song", daw_core::time::Tempo::default());
        studio
            .project
            .tracks
            .push(media_track(1, 2, source.clone()));
        studio.project_path = Some(project_file.clone());
        studio.dirty = true;
        studio.decode_cached(&source).unwrap();
        let before = dir.join("before.wav");
        let graph = studio.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &ArrangementSchedule::default(), 512, &before, 48_000)
            .unwrap();
        studio.start_save_with_media(project_file.clone(), false);
        studio.wait_for_save();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let manifest = crate::project_media::read_manifest(&project_file).unwrap();
        assert_eq!(manifest.assets.len(), 1);
        assert!(manifest.assets[0].path.is_absolute());

        let renamed = dir.join("external/renamed.wav");
        std::fs::rename(&source, &renamed).unwrap();
        let mut reopened = Studio::with_sample_rate(48_000);
        reopened.load_project_path(project_file.clone());
        assert_eq!(reopened.missing_media.len(), 1);
        assert!(reopened.missing_media[0].expected.is_some());

        // Skip keeps the reference and renders silence instead of failing.
        let skipped = dir.join("skipped.wav");
        let graph = reopened.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &ArrangementSchedule::default(), 512, &skipped, 48_000)
            .unwrap();
        let mut wav = hound::WavReader::open(&skipped).unwrap();
        assert!(
            wav.samples::<f32>()
                .all(|sample| sample.unwrap().abs() < 1e-6)
        );
        assert!(matches!(
            &reopened.project.tracks[0].clips[0].kind,
            ClipKind::Audio(audio) if audio.source == source
        ));

        reopened.relink_missing_media(&source, renamed.clone());
        assert!(reopened.error.is_none(), "{:?}", reopened.error);
        assert!(reopened.missing_media.is_empty());
        assert!(matches!(
            &reopened.project.tracks[0].clips[0].kind,
            ClipKind::Audio(audio) if audio.source == renamed
        ));
        // Saving after relink drops the stale path instead of accumulating it.
        reopened.start_save_with_media(project_file.clone(), false);
        reopened.wait_for_save();
        let manifest = crate::project_media::read_manifest(&project_file).unwrap();
        assert_eq!(manifest.assets.len(), 1);
        assert_eq!(manifest.assets[0].path, renamed);
        let after = dir.join("after.wav");
        let graph = reopened.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &ArrangementSchedule::default(), 512, &after, 48_000)
            .unwrap();
        assert_eq!(
            std::fs::read(&before).unwrap(),
            std::fs::read(&after).unwrap(),
            "relinked project does not match the original export"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
