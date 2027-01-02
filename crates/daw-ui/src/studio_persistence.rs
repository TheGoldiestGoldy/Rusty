// SPDX-License-Identifier: GPL-3.0-or-later
// Durable project saves and recoverable background snapshots. No project
// or audio data is overwritten until a complete temporary file is synced.

use super::*;

pub(super) fn atomic_save_project(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let Some(dir) = path.parent() else {
        return Err("project path has no parent directory".into());
    };
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let filename = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dir.join(format!(
        ".{filename}.{}.{}.tmp",
        std::process::id(),
        timestamp
    ));
    let result = (|| -> Result<(), String> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("create save tempfile {}: {e}", tmp.display()))?;
        file.write_all(bytes)
            .map_err(|e| format!("write save tempfile: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("sync save tempfile: {e}"))?;
        drop(file);
        std::fs::rename(&tmp, path).map_err(|e| format!("Commit project save: {e}"))?;
        // Persist the new name too, or a power cut can bring back the old
        // file. The save itself is complete, and some network filesystems
        // cannot sync a folder, so a failure here is only reported.
        if let Err(error) = crate::project_media::sync_directory(dir) {
            eprintln!("Rusty saved the file, but could not sync its folder: {error}");
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// How many autosaves each project keeps unless Settings > GENERAL says
/// otherwise.
pub(super) const AUTOSAVE_KEEP_DEFAULT: usize = 5;

pub(super) const STILL_SAVING: &str = "still saving the project; try again when the save finishes.";

/// A save running on a background thread.
pub(super) struct SaveJob {
    pub(super) path: PathBuf,
    pub(super) revision: u64,
    pub(super) started: Instant,
    pub(super) rx: autosave_mpsc::Receiver<Result<SaveResult, String>>,
    /// Plug-ins whose latest state the file lacks, and why.
    pub(super) uncaptured: Vec<String>,
}

pub(super) struct SaveResult {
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
    impulse_rewrites: Vec<(PathBuf, PathBuf)>,
    /// The file as this save left it.
    stamp: Option<FileStamp>,
    /// The copy kept because the save changed the file's format version.
    kept_original: Option<PathBuf>,
    /// Plug-in values the file carries beside the saved states.
    values: Vec<daw_core::plugin_state::PendingPluginValues>,
}

/// A pending autosave. Its revision may belong to a project that has since closed.
pub(super) struct AutosaveJob {
    pub(super) revision: Option<u64>,
    pub(super) rx: autosave_mpsc::Receiver<Result<PathBuf, String>>,
}

/// One autosave offered by File → Recover.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct AutosaveEntry {
    pub(super) path: PathBuf,
    /// Seconds since the Unix epoch when it was written.
    pub(super) written: u64,
    pub(super) bytes: u64,
    /// Project summary when the file loads completely. `None` means the
    /// candidate is damaged or foreign: it stays on disk and is never
    /// offered as a restore and never deleted by rotation.
    pub(super) preview: Option<AutosavePreview>,
}

/// What a valid autosave holds, so the recovery window can preview it before
/// anything is replaced.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct AutosavePreview {
    pub(super) read_only: bool,
    pub(super) name: String,
    pub(super) tracks: usize,
    pub(super) clips: usize,
}

/// The app data folder (~/.local/share/rustie). None in unit tests so they
/// never touch the real user profile.
pub(super) fn default_state_root() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    std::env::var_os("XDG_DATA_HOME")
        .filter(|dir| !dir.is_empty())
        .map(|dir| PathBuf::from(dir).join("rustie"))
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share/rustie"))
        })
}

/// User templates live in the User Library, beside samples and presets:
/// ~/Music/Rusty/User Library/Templates. None in unit tests so they never
/// touch the real home folder.
pub(super) fn default_templates_root() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Music/Rusty/User Library/Templates"))
}

pub(super) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Folder name of a saved project's autosaves. `key` is its path.
pub(super) fn autosave_folder(name: &str, key: &str) -> String {
    let name = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(28)
        .collect::<String>();
    let name = if name.is_empty() { "untitled" } else { &name };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    key.to_owned().hash(&mut hasher);
    format!("{name}-{:016x}", hasher.finish())
}

/// "just now", "4 min ago", "3 h ago", "2 days ago".
pub(super) fn age_label(written: u64, now: u64) -> String {
    let age = now.saturating_sub(written);
    match age {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", age / 60),
        3600..=86_399 => format!("{} h ago", age / 3600),
        _ => format!("{} days ago", age / 86_400),
    }
}

/// Timestamped Rusty autosaves in `dir`, newest first, with a preview only
/// when the file loads completely. Damaged files are listed (so they can be
/// reported) and are never deleted.
pub(super) fn list_autosaves(dir: &Path) -> Vec<AutosaveEntry> {
    let mut list = list_autosave_files(dir);
    for entry in &mut list {
        entry.preview = read_autosave_preview(&entry.path);
    }
    list
}

/// Timestamps and sizes only: rotation of a full folder stays cheap.
fn list_autosave_files(dir: &Path) -> Vec<AutosaveEntry> {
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
                preview: None,
            })
        })
        .collect();
    list.sort_by_key(|entry| std::cmp::Reverse(entry.written));
    list
}

/// A project summary for a complete autosave, or None when the bytes do not
/// load as a project. Reading and validating is the same path File → Open
/// uses, so a candidate that previews is a candidate that opens.
fn read_autosave_preview(path: &Path) -> Option<AutosavePreview> {
    let bytes = std::fs::read(path).ok()?;
    let loaded = daw_core::load_project_bytes(&bytes).ok()?;
    let clips = loaded
        .project
        .tracks
        .iter()
        .map(|track| track.clips.len() + track.session_slots.len())
        .sum();
    Some(AutosavePreview {
        read_only: loaded.read_only.is_some(),
        name: loaded.project.name.clone(),
        tracks: loaded.project.tracks.len(),
        clips,
    })
}

/// An autosave written after the saved file was last written holds work the
/// file does not.
pub(super) fn autosave_is_newer_than_saved(entry: &AutosaveEntry, saved_at: Option<u64>) -> bool {
    saved_at.is_some_and(|saved| entry.written > saved)
}

/// The newest candidate that actually loads.
pub(super) fn newest_valid_autosave(entries: &[AutosaveEntry]) -> Option<&AutosaveEntry> {
    entries.iter().find(|entry| entry.preview.is_some())
}

/// When an autosave counts as written for ordering: the later of its file
/// name stamp and its modification time, so a clock that ran ahead cannot make
/// a fresh file look old (or an old file look fresh).
fn autosave_order_key(entry: &AutosaveEntry) -> u64 {
    let modified = std::fs::metadata(&entry.path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |age| age.as_secs());
    entry.written.max(modified)
}

/// Delete old autosaves, oldest first, but only files that still load as a
/// project: our own completed writes. A damaged or foreign file is evidence
/// and is kept; it never hides a valid candidate from Recover.
/// `protect` (the file just written) is never deleted and takes the first of
/// the `keep` places.
/// A folder that holds another session's unresolved lock is left alone.
pub(super) fn rotate_autosaves_protecting(dir: &Path, keep: usize, protect: Option<&Path>) {
    if lock_is_foreign(dir) {
        return;
    }
    let mut candidates = list_autosave_files(dir);
    candidates.sort_by_key(|entry| std::cmp::Reverse(autosave_order_key(entry)));
    let mut kept = 0usize;
    if let Some(protect) = protect
        && candidates.iter().any(|entry| entry.path == protect)
    {
        kept += 1;
    }
    for entry in candidates {
        if protect == Some(entry.path.as_path()) {
            continue;
        }
        if read_autosave_preview(&entry.path).is_none() {
            continue;
        }
        kept += 1;
        if kept > keep {
            let _ = std::fs::remove_file(&entry.path);
        }
    }
}

pub(super) fn write_autosave(
    dir: &Path,
    bytes: &[u8],
    now: u64,
    keep: usize,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut path = dir.join(format!("autosave-{now}.rusty"));
    let mut bump = now;
    while path.exists() {
        bump += 1;
        path = dir.join(format!("autosave-{bump}.rusty"));
    }
    atomic_save_project(&path, bytes)?;
    rotate_autosaves_protecting(dir, keep, Some(&path));
    Ok(path)
}

/// One user template: a project file plus copies of the media it uses.
/// Templates are ordinary project folders under the User Library, so a user
/// can inspect, back up or delete one with a file manager.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TemplateEntry {
    /// Folder name, also the stable value stored in preferences.
    pub(super) slug: String,
    /// Display name from the template's project file.
    pub(super) name: String,
    pub(super) project: PathBuf,
}

/// A stable folder name for a template. Letters, digits, `-` and `_` survive;
/// every other run of characters becomes one `-`.
pub(super) fn template_slug(name: &str) -> String {
    let mut slug = String::new();
    let mut dash = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            slug.push(c);
            dash = false;
        } else if !dash && !slug.is_empty() {
            slug.push('-');
            dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    slug.chars().take(64).collect()
}

/// Every template under `root`, by display name. A folder without a loadable
/// project file is skipped; it is never modified or deleted.
pub(super) fn list_templates(root: &Path) -> Vec<TemplateEntry> {
    let mut list = Vec::new();
    let Ok(items) = std::fs::read_dir(root) else {
        return list;
    };
    for item in items.flatten() {
        if !item.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let slug = item.file_name().to_string_lossy().into_owned();
        if slug.starts_with('.') {
            continue;
        }
        let project = item.path().join(format!("{slug}.rusty"));
        if !project.is_file() {
            continue;
        }
        let name = std::fs::read(&project)
            .ok()
            .and_then(|bytes| daw_core::load_project_bytes(&bytes).ok())
            .map(|loaded| loaded.project.name)
            .unwrap_or_else(|| slug.clone());
        list.push(TemplateEntry {
            slug,
            name,
            project,
        });
    }
    list.sort_by_cached_key(|entry| entry.name.to_lowercase());
    list
}

/// A distinct file name inside `dir`, keeping the extension.
fn free_name_in(dir: &Path, file_name: &str) -> String {
    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "media".into());
    let extension = path
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();
    let mut candidate = format!("{stem}{extension}");
    let mut bump = 1;
    while dir.join(&candidate).exists() {
        candidate = format!("{stem}-{bump}{extension}");
        bump += 1;
    }
    candidate
}

/// True when the project file at `saved` loads and its text never names `dir`.
pub(super) fn saved_file_is_independent_of(saved: &Path, dir: &Path) -> bool {
    let Ok(bytes) = std::fs::read(saved) else {
        return false;
    };
    if daw_core::load_project_bytes(&bytes).is_err() {
        return false;
    }
    let needle = dir.to_string_lossy();
    !String::from_utf8_lossy(&bytes).contains(needle.as_ref())
}

/// `<slug>-<pid>-<nanoseconds>` with a plain slug: the only names a window
/// creates under `.instances`. Returns the owning pid.
fn instance_owner_pid(name: &str) -> Option<u32> {
    let (rest, nanos) = name.rsplit_once('-')?;
    let (slug, pid) = rest.rsplit_once('-')?;
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let plain = !slug.is_empty()
        && slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !plain || !digits(pid) || !digits(nanos) {
        return None;
    }
    pid.parse().ok().filter(|pid| *pid > 0)
}

/// Remove template instance folders left by windows that are gone (a crash, a
/// kill, quitting without a clean exit). Only real directories with the exact
/// instance name whose owning process no longer exists, and that no `keep`
/// path (media a pending recovery still needs) lives in, are touched; links, other
/// names and a running window's folder are left alone. Returns the count.
pub(super) fn sweep_stale_template_instances(templates_root: &Path, keep: &[PathBuf]) -> usize {
    let Ok(entries) = std::fs::read_dir(templates_root.join(".instances")) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(instance_owner_pid) else {
            continue;
        };
        // DirEntry::file_type does not follow links.
        if !entry.file_type().is_ok_and(|kind| kind.is_dir())
            || Path::new(&format!("/proc/{pid}")).exists()
        {
            continue;
        }
        // A recoverable autosave may still name this folder's media.
        let path = entry.path();
        if keep.iter().any(|used| used.starts_with(&path)) {
            continue;
        }
        if std::fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Media named by every autosave a user can still open. A clean exit leaves
/// autosaves without a session lock, so locks are not consulted.
fn autosaved_media(autosaves_root: &Path) -> Vec<PathBuf> {
    let Ok(folders) = std::fs::read_dir(autosaves_root) else {
        return Vec::new();
    };
    folders
        .flatten()
        .flat_map(|folder| list_autosave_files(&folder.path()))
        .flat_map(|entry| project_file_media(&entry.path))
        .collect()
}

/// Media paths a project file names, or none when it does not load.
pub(super) fn project_file_media(path: &Path) -> Vec<PathBuf> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| daw_core::load_project_bytes(&bytes).ok())
        .map(|loaded| crate::project_media::referenced_paths(&loaded.project))
        .unwrap_or_default()
}

/// Which template dialog is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TemplateMode {
    Save,
    New,
}

/// File → Save as Template / New from Template dialog state.
#[derive(Clone, Debug)]
pub(super) struct TemplateUi {
    pub(super) mode: TemplateMode,
    pub(super) name: String,
    pub(super) entries: Vec<TemplateEntry>,
    pub(super) selected: Option<usize>,
    pub(super) error: Option<String>,
}

/// What a running Rusty writes beside its autosaves. A lock whose process is
/// gone marks a session that did not close cleanly.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct SessionLock {
    pub(super) pid: u32,
    /// `/proc/<pid>/stat` start time: PIDs are reused, start times are not.
    pub(super) start_time: u64,
    /// The boot these two belong to. Locks of older versions have none.
    pub(super) boot: Option<String>,
    pub(super) project: String,
    pub(super) path: Option<PathBuf>,
    pub(super) written: u64,
}

impl SessionLock {
    /// What says that this window holds the song now. None without /proc:
    /// such a lock could never be told from a dead one.
    pub(super) fn of_this_window(project: &str, path: Option<&Path>) -> Option<Self> {
        Some(Self {
            pid: std::process::id(),
            start_time: process_start_time(std::process::id())?,
            boot: THIS_BOOT.clone(),
            project: project.to_string(),
            path: lock_path(path),
            written: unix_now(),
        })
    }

    pub(super) fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "pid": self.pid,
            "start_time": self.start_time,
            "boot": self.boot,
            "project": self.project,
            "path": self.path,
            "written": self.written,
        })
    }

    /// A lock file with a missing or mistyped required field is not a lock.
    fn from_json(value: &serde_json::Value) -> Option<Self> {
        Some(Self {
            pid: u32::try_from(value.get("pid")?.as_u64()?).ok()?,
            start_time: value.get("start_time")?.as_u64()?,
            boot: value
                .get("boot")
                .and_then(|boot| boot.as_str())
                .map(str::to_owned),
            project: value.get("project")?.as_str()?.to_string(),
            path: value
                .get("path")
                .and_then(|p| p.as_str())
                .map(PathBuf::from),
            written: value.get("written")?.as_u64()?,
        })
    }
}

/// A session found at startup that this window does not own.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct StaleSession {
    pub(super) dir: PathBuf,
    pub(super) lock: SessionLock,
    /// Newest autosave that still loads, if any.
    pub(super) newest: Option<AutosaveEntry>,
    /// An older valid copy was selected because a newer file did not load.
    pub(super) newer_damaged: bool,
    /// True when the writing process is still running.
    pub(super) live: bool,
    /// The takes that were cut off in this session.
    pub(super) takes: Vec<TakeReport>,
    /// The song's own file was written after the copy that is offered.
    pub(super) song_newer: bool,
}

impl StaleSession {
    /// Recovering would replace work a live writer still owns.
    pub(super) fn can_recover(&self) -> bool {
        !self.live && self.newest.is_some()
    }

    fn can_open_saved(&self) -> bool {
        self.lock.path.as_ref().is_some_and(|path| path.is_file())
    }

    pub(super) fn can_save_as(&self) -> bool {
        self.can_recover()
            && !self
                .newest
                .as_ref()
                .and_then(|e| e.preview.as_ref())
                .is_some_and(|p| p.read_only)
    }

    fn recovery_status(&self) -> (&'static str, Color32) {
        if self.live {
            ("still open", EG_BONE)
        } else if self.newest.is_none() {
            ("can't recover", EG_AMBER)
        } else if self.newer_damaged {
            ("newest damaged", EG_AMBER)
        } else {
            ("interrupted", EG_EMBER_HI)
        }
    }

    pub(super) fn recovery_detail(&self, now: u64) -> (String, &'static str) {
        let (summary, hint) = self.copy_detail(now);
        self.with_takes(summary, hint)
    }

    fn copy_detail(&self, now: u64) -> (String, &'static str) {
        if self.live {
            return (
                "open in another window".into(),
                if self.can_open_saved() {
                    "open the saved project read-only. the other window keeps its session."
                } else {
                    "the other window keeps its session. there is no saved file to open."
                },
            );
        }
        let Some((entry, preview)) = self
            .newest
            .as_ref()
            .and_then(|e| Some((e, e.preview.as_ref()?)))
        else {
            return (
                "every autosave of this session is missing or damaged".into(),
                if self.can_open_saved() {
                    "open the last saved project read-only to look at it; this offer stays. discard ends it. no file is deleted."
                } else {
                    "it was never saved, so there is nothing to open. discard removes this entry. no file is deleted."
                },
            );
        };
        if preview.read_only {
            return (
                if self.newer_damaged {
                    "earlier valid autosave · newer Rusty version".into()
                } else {
                    "newer Rusty version".into()
                },
                "this copy opens read-only. use a newer Rusty to recover all fields.",
            );
        }
        let counts = format!("{} tracks · {} clips", preview.tracks, preview.clips);
        if self.newer_damaged {
            (
                format!(
                    "earlier valid autosave · {} · {counts}",
                    age_label(entry.written, now)
                ),
                "recover opens the earlier copy. the damaged file stays on disk.",
            )
        } else {
            (
                format!("{counts} · newest valid autosave"),
                "recover opens an unsaved copy. the original project stays untouched.",
            )
        }
    }

    fn recovery_row(&self, ui: &mut egui::Ui, now: u64, selected: bool) -> egui::Response {
        let path = self.lock.path.as_ref().map_or_else(
            || "no saved project".to_string(),
            |p| p.display().to_string(),
        );
        let short_path = std::env::var_os("HOME").and_then(|home| {
            let tail = self.lock.path.as_ref()?.strip_prefix(home).ok()?;
            Some(format!("~/{}", tail.display()))
        });
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 62.0), Sense::click());
        let response = response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_ui(|ui| {
                ui.label(&self.lock.project);
                ui.label(&path);
                if let Some(preview) = self
                    .newest
                    .as_ref()
                    .and_then(|entry| entry.preview.as_ref())
                {
                    ui.label(format!(
                        "autosave · {} · {} tracks · {} clips",
                        preview.name, preview.tracks, preview.clips
                    ));
                }
            });
        if response.gained_focus() {
            response.scroll_to_me(None);
        }
        if !ui.is_rect_visible(rect) {
            return response;
        }
        let painter = ui.painter_at(rect);
        if response.hovered() || response.has_focus() && !selected {
            painter.rect_filled(rect, 0, EG_COBALT_LO);
        }
        painter.hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            Stroke::new(1.0_f32, EG_LINE),
        );
        if selected || response.has_focus() {
            let ink = if response.has_focus() && !selected {
                EG_BONE
            } else {
                EG_COBALT
            };
            painter.rect_stroke(rect, 0, Stroke::new(2.0_f32, ink), egui::StrokeKind::Inside);
        }
        let y = rect.center().y;
        let x = rect.left() + 14.0;
        painter.text(
            Pos2::new(x, y),
            egui::Align2::LEFT_CENTER,
            if selected { "▶" } else { "○" },
            eg_ui(13.0),
            if selected { EG_COBALT } else { EG_ASH },
        );
        let (status, ink) = self.recovery_status();
        let narrow = rect.width() < 540.0;
        let status_x = rect.right() - if narrow { 126.0 } else { 262.0 };
        let left = x + if narrow { 16.0 } else { 34.0 };
        let line = |text, y, font, color| {
            let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
            job.wrap.max_width = (status_x - left - 12.0).max(1.0);
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
            let galley = painter.layout_job(job);
            painter.galley(Pos2::new(left, y), galley, color);
        };
        line(
            self.lock.project.clone(),
            y - 20.0,
            eg_display(16.0),
            EG_BONE,
        );
        line(short_path.unwrap_or(path), y + 3.0, eg_mono(12.0), EG_ASH);
        painter.text(
            Pos2::new(status_x, y - if narrow { 10.0 } else { 0.0 }),
            egui::Align2::LEFT_CENTER,
            status,
            eg_mono(12.0),
            ink,
        );
        let written = self
            .newest
            .as_ref()
            .map_or(self.lock.written, |entry| entry.written);
        painter.text(
            Pos2::new(rect.right() - 12.0, y + if narrow { 10.0 } else { 0.0 }),
            egui::Align2::RIGHT_CENTER,
            age_label(written, now),
            eg_mono(12.0),
            EG_BONE,
        );
        response
    }
}

/// Field 22 of `/proc/<pid>/stat` (start time in clock ticks). The command
/// name is in parentheses and may contain spaces, so parse after the last `)`.
/// None for a process that has ended but was not collected by its parent yet.
pub(super) fn process_start_time(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = stat.get(stat.rfind(')')? + 1..)?.split_whitespace();
    if matches!(fields.next()?, "Z" | "X") {
        return None;
    }
    fields.nth(18)?.parse().ok()
}

/// Changes with every start of the computer. After one, the same PID and start
/// time can name another process.
static THIS_BOOT: std::sync::LazyLock<Option<String>> = std::sync::LazyLock::new(|| {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(id.trim().to_owned())
});

/// Whether `pid` runs Rusty: the installed program, a build from source or
/// this very one. A window of either must see that the other still records.
fn is_rusty(pid: u32) -> bool {
    // In tests the process that started them stands for another window.
    if cfg!(test) && pid == std::os::unix::process::parent_id() {
        return true;
    }
    let name = |pid: &str| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok();
    name(&pid.to_string()).is_some_and(|found| {
        matches!(found.as_str(), "rusty\n" | "daw-ui\n") || Some(found) == name("self")
    })
}

/// The song's file as a lock names it. Another window compares it from its own
/// working directory.
pub(super) fn lock_path(path: Option<&Path>) -> Option<PathBuf> {
    path.map(|path| std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()))
}

/// Best effort: a lock is written for crash detection, never for correctness.
pub(super) fn write_session_lock(
    dir: &Path,
    project: &str,
    path: Option<&Path>,
) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| format!("Create session folder: {error}"))?;
    // Rather no lock than risk offering a live window's work for recovery.
    let lock =
        SessionLock::of_this_window(project, path).ok_or("process start time is unavailable")?;
    let bytes = serde_json::to_vec_pretty(&lock.to_json()).map_err(|error| error.to_string())?;
    atomic_save_project(&dir.join("session.lock"), &bytes)
}

pub(super) fn read_session_lock(dir: &Path) -> Option<SessionLock> {
    let bytes = std::fs::read(dir.join("session.lock")).ok()?;
    SessionLock::from_json(&serde_json::from_slice(&bytes).ok()?)
}

/// A lock is live only when its exact process (PID and start time) still
/// runs, so a recycled PID is correctly treated as a dead owner. After a
/// restart of the computer the two can name a stranger, and a lock from a
/// sandbox or an older version does not say which boot they belong to. So the
/// process must also be a Rusty.
pub(super) fn lock_is_live(lock: &SessionLock) -> bool {
    process_start_time(lock.pid) == Some(lock.start_time)
        && (lock.boot.is_none() || THIS_BOOT.is_none() || lock.boot == *THIS_BOOT)
        && is_rusty(lock.pid)
}

/// True when `dir` holds a lock written by this very process.
pub(super) fn lock_is_ours(dir: &Path) -> bool {
    read_session_lock(dir).is_some_and(|lock| lock.pid == std::process::id() && lock_is_live(&lock))
}

/// Remove the lock of a session that has ended. Only exactly `lock`: that of a
/// running window or a newer one stays.
fn remove_ended_lock(dir: &Path, lock: &SessionLock) {
    if !lock_is_live(lock) && read_session_lock(dir).as_ref() == Some(lock) {
        let _ = std::fs::remove_file(dir.join("session.lock"));
        remove_empty_session_folder(dir);
    }
}

/// True when `dir` holds a lock that some other process (or an earlier run
/// of this PID) wrote.
pub(super) fn lock_is_foreign(dir: &Path) -> bool {
    read_session_lock(dir).is_some() && !lock_is_ours(dir)
}

/// Sessions in the autosave root that this window does not own. The one that
/// was used last stands first. One that has ended and left no autosave has
/// nothing to offer: it gets no row, and its lock goes.
pub(super) fn scan_sessions(root: &Path) -> Vec<StaleSession> {
    scan_sessions_with(root, Vec::new())
}

/// The same, with what the next start made of the cut-off takes: each report
/// with the folder of its session. Such a session has a row also without an
/// autosave.
pub(super) fn scan_sessions_with(
    root: &Path,
    mut reports: Vec<(PathBuf, TakeReport)>,
) -> Vec<StaleSession> {
    let mut sessions = Vec::new();
    let Ok(items) = std::fs::read_dir(root) else {
        return sessions;
    };
    for item in items.flatten() {
        if !item.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let dir = item.path();
        let Some(lock) = read_session_lock(&dir) else {
            continue;
        };
        let live = lock_is_live(&lock);
        // Our own session is not something to offer back to us.
        if live && lock.pid == std::process::id() {
            continue;
        }
        let entries = list_autosaves(&dir);
        let takes: Vec<_> = reports
            .extract_if(.., |(folder, _)| *folder == dir)
            .map(|(_, report)| report)
            .collect();
        if entries.is_empty() && takes.is_empty() && !live {
            remove_ended_lock(&dir, &lock);
            continue;
        }
        let newest = newest_valid_autosave(&entries).cloned();
        let modified = |file: &Path| fs::metadata(file).and_then(|file| file.modified()).ok();
        let song_newer = !live
            && takes.is_empty()
            && lock
                .path
                .as_deref()
                .and_then(modified)
                .zip(newest.as_ref().and_then(|copy| modified(&copy.path)))
                .is_some_and(|(song, copy)| song > copy);
        sessions.push(StaleSession {
            takes,
            song_newer,
            newer_damaged: newest.is_some() && entries.first().is_some_and(|e| e.preview.is_none()),
            dir,
            lock,
            newest,
            live,
        });
    }
    // The lock says when a session began, its autosaves how long it went on.
    sessions.sort_by_key(|session: &StaleSession| {
        let saved = session.newest.as_ref().map_or(0, |entry| entry.written);
        std::cmp::Reverse(session.lock.written.max(saved))
    });
    sessions
}

impl Studio {
    pub(super) fn write_own_lock(&mut self) {
        let dir = self.autosave_dir();
        // A read-only window does not hold the file: another one may write it.
        let held = self
            .project_path
            .as_deref()
            .filter(|_| self.read_only.is_none());
        let claimed = self.recovery.claim_lock(dir, &self.project.name, held);
        if let Err(error) = claimed {
            self.status = format!("Session lock not written: {error}");
        }
    }

    /// End the offer of a session the user just recovered or discarded, then
    /// claim the folder. Only the exact lock that was offered, with a dead
    /// owner, is removed; a live owner's lock or a newer one is never touched.
    pub(super) fn release_stale_lock(&mut self, session: &StaleSession) {
        remove_ended_lock(&session.dir, &session.lock);
        // A take that is not in the copy is offered again at the next start.
        for take in &session.takes {
            if matches!(take.found, TakeFound::Back { .. }) {
                self.recovery.takes.remove(take.note.clone());
            }
        }
        self.write_own_lock();
    }

    /// End the offer for good, also of the takes that could not be put back.
    /// Their sound files stay.
    pub(super) fn discard_session(&mut self, session: &StaleSession) {
        for take in &session.takes {
            self.recovery.takes.remove(take.note.clone());
        }
        self.release_stale_lock(session);
    }

    /// The recovered song is on disk again, so its crashed session is settled.
    fn settle_recovered_session(&mut self) {
        if let Some(session) = self.recovery.take_recovered_from() {
            self.release_stale_lock(&session);
        }
    }

    /// Whether this save collects media into the project. A project made
    /// from a template owns copies in the template's instance folder; the
    /// in-memory project keeps pointing at them (so playback and undo keep
    /// working), so every save that still references that folder collects, and
    /// the first save always does, instead of asking. The saved file therefore
    /// never points into a folder that is not part of the project.
    pub(super) fn must_copy_media(&self, first_save: bool) -> bool {
        if let Some(root) = self.templates.root() {
            // Any template instance folder counts, including one a recovered
            // autosave names: the next start-up sweep may remove it.
            let instances = root.join(".instances");
            let referenced = crate::project_media::referenced_paths(&self.project)
                .iter()
                .any(|path| path.starts_with(&instances));
            if referenced || (first_save && self.recovery.has_template_instance()) {
                return true;
            }
        }
        false
    }

    pub(super) fn project_save_in_progress(&mut self) -> bool {
        if !self.save_unfinished() {
            return false;
        }
        self.complain_about_save(STILL_SAVING.into());
        true
    }

    /// File → New Project and the explicit demo entry. A running take blocks
    /// the transition; unsaved work gets a save / discard / cancel prompt
    /// instead of being thrown away.
    pub(super) fn new_project_request(&mut self, target: NewProjectTarget) {
        if self.new_project_prompt.is_some() {
            return;
        }
        self.pending_empty_lane_seek = None;
        if self.audio_take_active() {
            self.error = Some("finish the active take before opening another project.".into());
            return;
        }
        if self.project_save_in_progress() {
            return;
        }
        if self.has_unsaved_work() {
            self.new_project_prompt = Some(target);
        } else {
            self.perform_new_project(target);
        }
    }

    /// After a successful save: start the New Project that was waiting, but
    /// only if no edit arrived while the save was writing.
    pub(super) fn complete_pending_new_project(&mut self) {
        if self.file_window.is_some() {
            // Its question is about the song on screen.
            return;
        }
        let Some(target) = self.pending_after_save.take() else {
            return;
        };
        if self.has_unsaved_work() {
            self.error =
                Some("not opened: edits arrived while saving and are still unsaved.".into());
            return;
        }
        self.perform_new_project(target);
    }

    pub(super) fn perform_new_project(&mut self, target: NewProjectTarget) {
        // A mapped record control can start a take while the modal is open.
        if self.audio_take_active() {
            self.error = Some("finish the active take before opening another project.".into());
            return;
        }
        if self.project_save_in_progress() {
            return;
        }
        match target {
            NewProjectTarget::Blank => {
                if self.install_unsaved_project(Self::empty_project()) {
                    self.status = "new project · add a midi track to start".into();
                }
            }
            NewProjectTarget::Demo => {
                if self.install_unsaved_project(Self::demo_project()) {
                    self.status = "demo song · save as to keep your changes".into();
                }
            }
            NewProjectTarget::Template(template) => {
                if let Err(error) = self.instantiate_template(&template) {
                    self.error = Some(error);
                }
            }
            NewProjectTarget::File(path) => {
                self.load_project_path(path);
            }
            NewProjectTarget::Autosave(path) => {
                self.recover_from(path);
            }
        }
    }

    /// Install a fresh unsaved project through the same path as a saved one,
    /// then drop every gesture, job and meter that belonged to the project it
    /// replaced. Configuration (devices, settings, templates) is untouched.
    pub(super) fn install_unsaved_project(&mut self, project: Project) -> bool {
        if !self.install_project_at(None, project, HashMap::new(), Vec::new()) {
            return false;
        }
        self.write_own_lock();
        true
    }

    pub(super) fn save_before_new_project(&mut self) {
        self.pending_after_save = self.new_project_prompt.take();
        self.save_project(false);
        if self.save_job.is_none() && self.file_window.is_none() {
            // The save was refused.
            self.pending_after_save = None;
        }
    }

    pub(super) fn new_project_window(&mut self, ctx: &egui::Context) {
        let Some(target) = self.new_project_prompt.as_ref() else {
            return;
        };
        // Keep the entire request, including the target, until Save can
        // include the retiring plug-ins. Audio health polls their replies.
        if self.plugin_starts.keeps_settings() {
            repaint::after(ctx, repaint::MOTION);
            return;
        }
        let question = format!(
            "save \"{}\" before opening {}?",
            self.project.name,
            match target {
                NewProjectTarget::Blank => "a new project".into(),
                NewProjectTarget::Demo => "the demo song".into(),
                NewProjectTarget::Template(template) => template.name.clone(),
                NewProjectTarget::File(path) => {
                    let name = path.file_stem().unwrap_or_default();
                    format!("\"{}\"", name.to_string_lossy())
                }
                NewProjectTarget::Autosave(_) => "the autosave".into(),
            }
        );
        let help = [
            "save this project, then open the other one.",
            "leave these edits unsaved. the recovery autosave stays on disk.",
        ];
        match ask_about_unsaved(ctx, "new_project_prompt", &question, help) {
            Some(UnsavedChoice::Save) => self.save_before_new_project(),
            Some(UnsavedChoice::Discard) => {
                if let Some(target) = self.new_project_prompt.take() {
                    self.perform_new_project(target);
                }
            }
            Some(UnsavedChoice::Cancel) => self.new_project_prompt = None,
            None => {}
        }
    }

    /// Startup: a configured default template replaces the empty project when
    /// no project was opened from the command line.
    pub(super) fn open_default_template_if_set(&mut self) {
        if self.project_path.is_some() || self.settings.default_template.is_empty() {
            return;
        }
        self.templates.refresh();
        let slug = self.settings.default_template.clone();
        let Some(template) = self.templates.by_slug(&slug) else {
            return;
        };
        if let Err(error) = self.instantiate_template(&template) {
            self.error = Some(format!("Default template: {error}"));
        }
    }

    /// File → Save as Template. The template owns copies of the media, so
    /// later edits to the project or its source files cannot change it.
    pub(super) fn save_as_template(&mut self, name: &str) -> Result<TemplateEntry, String> {
        let root = self
            .templates
            .root()
            .map(Path::to_path_buf)
            .ok_or("Templates need the user data folder")?;
        let slug = template_slug(name);
        if slug.is_empty() {
            return Err(if name.chars().any(char::is_alphanumeric) {
                "Template names use the letters A-Z, digits, - and _ for now; other alphabets are not supported yet. Add at least one of those characters.".into()
            } else {
                "Give the template a name with at least one letter or digit.".into()
            });
        }
        let dir = root.join(&slug);
        if dir.exists() {
            return Err(format!(
                "A template named \"{name}\" already exists. Choose another name; the existing template was left untouched."
            ));
        }
        std::fs::create_dir_all(dir.join("media"))
            .map_err(|error| format!("Create template folder: {error}"))?;
        let project_file = dir.join(format!("{slug}.rusty"));
        let result = (|| -> Result<(), String> {
            let mut project = self
                .history
                .snapshot(&mut self.project)
                .with_pending_plugin_values(self.pending_plugin_values())
                .to_project();
            let mut rewrites = HashMap::new();
            for source in crate::project_media::referenced_paths(&project) {
                if !source.is_file() {
                    return Err(format!(
                        "Template needs media that is missing: {}",
                        source.display()
                    ));
                }
                let file_name = source
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .ok_or_else(|| format!("Template cannot copy {}", source.display()))?;
                let candidate = free_name_in(&dir.join("media"), &file_name);
                let destination = dir.join("media").join(&candidate);
                std::fs::copy(&source, &destination)
                    .map_err(|error| format!("Copy template media: {error}"))?;
                rewrites.insert(source, PathBuf::from("media").join(candidate));
            }
            crate::project_media::rewrite_project_references(
                &mut project,
                &project_file,
                &rewrites,
            )?;
            let bytes = daw_core::project_to_json(&project, true)?;
            atomic_save_project(&project_file, &bytes)
        })();
        if let Err(error) = result {
            // Never leave a half-written template that blocks the name.
            let _ = std::fs::remove_dir_all(&dir);
            return Err(error);
        }
        let template = TemplateEntry {
            slug,
            name: name.trim().to_string(),
            project: project_file,
        };
        self.templates.refresh();
        self.status = format!("Saved template \"{}\"", template.name);
        Ok(template)
    }

    /// File → New from Template: a fresh unsaved project with its own media
    /// copies and its own object IDs. The template itself is only read.
    pub(super) fn instantiate_template(&mut self, template: &TemplateEntry) -> Result<(), String> {
        if self.audio_take_active() {
            return Err("finish the active take before opening a template.".into());
        }
        if self.new_project_prompt.is_some() {
            return Err("finish the new project prompt before opening a template.".into());
        }
        if self.save_unfinished() {
            return Err(STILL_SAVING.into());
        }
        let (mut project, read_only, warnings) = Self::read_project_file(&template.project)?;
        if let Some(reason) = read_only {
            return Err(reason);
        }
        let template_dir = template
            .project
            .parent()
            .ok_or("Template path has no folder")?
            .to_path_buf();
        let instance = template_dir
            .parent()
            .ok_or("Template folder has no parent")?
            .join(".instances")
            .join(format!(
                "{}-{}-{}",
                template.slug,
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |time| time.as_nanos())
            ));
        std::fs::create_dir_all(instance.join("media"))
            .map_err(|error| format!("Create template instance: {error}"))?;
        let result = (|| -> Result<(), String> {
            for source in Self::project_audio_sources(&project) {
                if !source.is_file() {
                    return Err(format!("Template media is missing: {}", source.display()));
                }
                let file_name = source
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "media.wav".into());
                let candidate = free_name_in(&instance.join("media"), &file_name);
                let destination = instance.join("media").join(&candidate);
                std::fs::copy(&source, &destination)
                    .map_err(|error| format!("Copy template media: {error}"))?;
                crate::project_media::replace_project_reference(
                    &mut project,
                    &source,
                    &destination,
                );
            }
            // Independent IDs: a template clone never shares identity with
            // the project it was saved from.
            let offset = project
                .next_object_id()
                .ok_or("Template ID space exhausted")?;
            project.offset_object_ids(offset)?;
            let mut media = HashMap::new();
            let mut missing = Vec::new();
            for source in Self::project_audio_sources(&project) {
                match Self::prepare_audio_file(&mut self.media_loader, &source, self.sample_rate) {
                    Ok(prepared) => {
                        media.insert(source, prepared);
                    }
                    Err(reason) => missing.push(crate::project_media::MissingMedia {
                        path: source,
                        reason,
                        expected: None,
                    }),
                }
            }
            if !self.install_project(template.project.clone(), project, media, missing) {
                return Err(self
                    .error
                    .take()
                    .unwrap_or_else(|| "could not install the template project".into()));
            }
            Ok(())
        })();
        if let Err(error) = result {
            let _ = std::fs::remove_dir_all(&instance);
            return Err(error);
        }
        self.project_path = None;
        self.dirty = true;
        self.recovery.set_template_instance(instance);
        self.write_own_lock();
        self.status = format!(
            "New project from template \"{}\" • Save As to keep it",
            template.name
        );
        if !warnings.is_empty() {
            let warning = warnings.join(" ");
            if let Some(error) = &mut self.error {
                error.push(' ');
                error.push_str(&warning);
            } else {
                self.error = Some(warning);
            }
        }
        Ok(())
    }

    /// Give up this project's template media copies, deleting them when
    /// nothing can still need them.
    pub(super) fn discard_template_instance(&mut self) {
        self.recovery
            .discard_template_instance(self.project_path.as_deref(), self.save_job.is_some());
    }

    /// At start-up, remove template folders that no window or autosave needs.
    pub(super) fn sweep_template_instances(&self) {
        let Some(root) = self.templates.root() else {
            return;
        };
        // Reading every autosave is only worth it when something may go.
        let any = std::fs::read_dir(root.join(".instances"))
            .is_ok_and(|mut folders| folders.next().is_some());
        if any {
            sweep_stale_template_instances(root, &autosaved_media(&self.recovery.autosaves_root()));
        }
    }

    /// Run cleanups that waited for a save to finish.
    pub(super) fn flush_deferred_instance_cleanup(&mut self) {
        self.recovery
            .flush_deferred_instance_cleanup(self.save_job.is_some());
    }

    /// Folder holding this session's rotating autosaves. A saved project has
    /// one that later sessions share. Unsaved work, a read-only view, and a
    /// project whose folder holds another session's lock use a folder of their
    /// own, so rotation never reaches that session's autosaves.
    pub(super) fn autosave_dir(&self) -> PathBuf {
        if self.read_only.is_none()
            && let Some(path) = &self.project_path
        {
            let shared = self
                .recovery
                .autosaves_root()
                .join(autosave_folder(&self.project.name, &path.to_string_lossy()));
            if !lock_is_foreign(&shared) {
                return shared;
            }
        }
        self.recovery.session_dir()
    }

    #[cfg(test)]
    pub(super) fn start_save(&mut self, path: PathBuf) {
        self.start_save_with_media(path, false);
    }

    /// Save the song with the plug-in settings that Rusty has already.
    pub(super) fn start_save_with_media(&mut self, path: PathBuf, collect_media: bool) {
        let song = self.song_without_asking_plugins();
        self.start_save_of(path, collect_media, song);
    }

    /// Save on a background thread from a shared snapshot. The UI thread
    /// only brings the snapshot up to date (changed tracks are copied).
    pub(super) fn start_save_of(&mut self, path: PathBuf, collect_media: bool, song: SongToSave) {
        let current = self.is_current_file(&path);
        if let Some(reason) = self.read_only.as_ref().filter(|_| current) {
            self.complain_about_save(format!("{reason} save did not overwrite it."));
            return;
        }
        let expected = self.recovery.seen_file().filter(|_| current);
        let SongToSave {
            snapshot,
            values,
            revision,
            uncaptured,
            takes,
        } = song;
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
                .map_err(|error| format!("resolve save path: {error}"))
                .and_then(|path| {
                    let directory = path.parent().expect("save path has a file name");
                    std::fs::create_dir_all(directory)
                        .map_err(|error| format!("create project folder: {error}"))?;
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
                    let original_impulses: Vec<_> = crate::project_media::impulse_paths(&project)
                        .map(Path::to_path_buf)
                        .collect();
                    if !collect_media {
                        crate::project_media::collect_required_impulses(
                            &mut project,
                            &target,
                            &mut previous,
                        )?;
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
                    let assets_bytes = manifest.assets.iter().map(|asset| asset.size_bytes).sum();
                    crate::project_media::rewrite_project_references(
                        &mut project,
                        &target,
                        &rewrites,
                    )?;
                    crate::project_media::ensure_portable_impulses(&project)?;
                    let impulse_rewrites = original_impulses
                        .into_iter()
                        .zip(crate::project_media::impulse_paths(&project))
                        .map(|(old, path)| (old, directory.join(path)))
                        .filter(|(old, new)| old != new)
                        .collect();
                    let mut portable_snapshot = ProjectSnapshot::new(&project);
                    portable_snapshot.relativize_frozen_renders(directory);
                    let bytes = portable_snapshot
                        .to_json(true)
                        .map_err(|error| format!("serialize project: {error}"))?;
                    // Someone may have written the file since it was checked.
                    if let (Some(seen), Some(now)) = (expected, FileStamp::of(&target))
                        && seen != now
                    {
                        return Err(CHANGED_DURING_SAVE.into());
                    }
                    let kept_original = keep_other_format(&target)?;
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
                        impulse_rewrites,
                        stamp: FileStamp::of(&target),
                        kept_original,
                        values,
                    })
                });
            let _ = tx.send(result);
        });
        self.recovery.saves.started(&mut self.status, collect_media);
        self.recovery.takes.save_begins(takes);
        self.save_job = Some(SaveJob {
            path,
            revision,
            started: Instant::now(),
            rx,
            uncaptured,
        });
    }

    pub(super) fn finish_save(&mut self, job: SaveJob, result: Result<SaveResult, String>) {
        match result {
            Ok(result) => {
                if self.project_path.as_ref() != Some(&job.path) {
                    self.read_only = None;
                    self.queued_take_follows_save(&job.path);
                }
                self.project_path = Some(job.path.clone());
                self.recovery.file_seen(result.stamp);
                self.recovery.set_values_in_file(result.values);
                // A user edit may arrive between starting the save and this
                // frame's history observation. Record it before relocation.
                self.history.sync(&mut self.project);
                self.history
                    .relocate_impulses(&mut self.project, &result.impulse_rewrites);
                let saved = if result.collected {
                    format!(
                        "saved {} · collected {} asset(s), {} kb; copied {} file(s), {} kb ({} ms)",
                        job.path.display(),
                        result.assets_count,
                        result.assets_bytes.div_ceil(1024),
                        result.copied_files,
                        result.copied_bytes.div_ceil(1024),
                        job.started.elapsed().as_millis()
                    )
                } else {
                    format!(
                        "saved {} ({} kb, {} ms)",
                        job.path.display(),
                        result.project_bytes.div_ceil(1024),
                        job.started.elapsed().as_millis()
                    )
                };
                let kept = result.kept_original.as_deref().and_then(Path::file_name);
                let note = kept.map_or_else(String::new, |kept| {
                    format!(
                        " · the earlier format is kept as backups/{}",
                        kept.to_string_lossy()
                    )
                });
                self.settle_failed_save(note);
                // The file lacks a take that still runs, so nothing calls the
                // song saved.
                let done = if self.audio_take_active() {
                    "written"
                } else {
                    "saved"
                };
                let mut save_warnings = Vec::new();
                if let Some(warning) = &result.manifest_warning {
                    save_warnings.push(format!(
                        "project {done}, but its media manifest was left untouched: {warning}"
                    ));
                }
                if !result.skipped_media.is_empty() {
                    save_warnings.push(format!(
                        "project {done}; {} media file(s) could not be read and kept their last identity: {}",
                        result.skipped_media.len(),
                        result.skipped_media.join("; ")
                    ));
                }
                if !job.uncaptured.is_empty() {
                    save_warnings.push(format!(
                        "project {done} without the latest settings of a plug-in, so it stays marked unsaved. {}",
                        job.uncaptured.join("; ")
                    ));
                }
                if !save_warnings.is_empty() {
                    self.complain_about_save(save_warnings.join(" "));
                }
                // Edits made while the thread wrote stay unsaved.
                if self.history.revision() == job.revision {
                    self.dirty = false;
                }
                if self.has_unsaved_work() || !job.uncaptured.is_empty() {
                    // Also a knob turned while the thread wrote, and a state
                    // the plug-in did not give.
                    self.dirty = true;
                }
                // The instance folder is kept: the open project may still
                // point at its copies until it is reopened from the saved file.
                self.write_own_lock();
                self.recovery.takes.save_ended(true);
                // Save As during a take may have moved the session to a folder
                // without an autosave.
                if self.audio_take_active() {
                    self.want_autosave_for_take();
                }
                if job.uncaptured.is_empty() {
                    self.settle_recovered_session();
                }
                let goes_on = self.start_next_save();
                if self.save_job.is_none() {
                    self.say_saved(saved);
                }
                if goes_on {
                    // Its end decides what a New Project or closing waits for.
                    return;
                }
                if job.uncaptured.is_empty() {
                    self.complete_pending_new_project();
                } else {
                    // Keep the recovery copy and the specific plug-in error.
                    self.pending_after_save = None;
                }
                self.close_after_save();
            }
            Err(error) => {
                self.recovery.takes.save_ended(false);
                self.pending_after_save = None;
                self.save_failed(job.path, error);
                self.start_next_save();
            }
        }
    }

    pub(super) fn poll_save(&mut self, ctx: &egui::Context) {
        self.flush_deferred_instance_cleanup();
        if let Some(job) = self.save_job.take() {
            match job.rx.try_recv() {
                Ok(result) => self.finish_save(job, result),
                Err(autosave_mpsc::TryRecvError::Empty) => self.save_job = Some(job),
                Err(autosave_mpsc::TryRecvError::Disconnected) => {
                    let error = "save stopped unexpectedly; the previous file is unchanged";
                    self.finish_save(job, Err(error.into()));
                }
            }
        }
        self.start_next_save();
        // The autosave of a take that ended in this frame starts in the next.
        if self.save_job.is_some() || self.recovery.take_ended() {
            repaint::poll(ctx, Duration::from_millis(30));
        }
    }

    pub(super) fn poll_autosave(&mut self, ctx: &egui::Context) {
        match self.recovery.poll_autosave_job() {
            AutosavePoll::Running => {
                repaint::poll(ctx, Duration::from_millis(50));
                return;
            }
            AutosavePoll::Saved => {
                self.forget_failed_autosave();
                self.write_own_lock();
                self.settle_recovered_session();
            }
            AutosavePoll::Failed(error) => self.autosave_failed(error),
            AutosavePoll::Idle => {}
        }
        // The question is about one of these files; rotation must not take it.
        let choosing = |target: &Option<NewProjectTarget>| {
            matches!(target, Some(NewProjectTarget::Autosave(_)))
        };
        if choosing(&self.new_project_prompt) || choosing(&self.pending_after_save) {
            return;
        }
        // Also of a clean song: a running take needs one to be put into.
        if self.recovery.take_autosave_due() {
            self.start_autosave();
            repaint::poll(ctx, Duration::from_millis(50));
            return;
        }
        if self.recovery.take_ended() {
            // The history may not have looked at the song since.
            self.history.sync(&mut self.project);
        }
        // Values can change without an edit: a knob in a plug-in's own window.
        let values_changed = self.recovery.compare_values_now()
            && self.pending_plugin_values() != self.recovery.values_in_autosave();
        if !self.dirty && !values_changed {
            self.recovery.settle_ended_take();
            return;
        }
        let due = match self.recovery.autosave_due(self.history.revision()) {
            AutosaveDue::Saved if values_changed && self.recovery.autosave_interval_over() => {
                AutosaveDue::Now
            }
            AutosaveDue::Saved if values_changed => AutosaveDue::Wait,
            due => due,
        };
        match due {
            AutosaveDue::Saved => {
                self.recovery.settle_ended_take();
                return;
            }
            AutosaveDue::Wait => {
                repaint::after(ctx, Duration::from_secs(5));
                return;
            }
            AutosaveDue::Now => {}
        }
        self.start_autosave();
        repaint::poll(ctx, Duration::from_millis(50));
    }

    /// Quitting with unsaved work, or during a take whose place in the song is
    /// not saved yet: leave an autosave that Recover can open. Returns whether
    /// there is one.
    pub(super) fn autosave_before_exit(&mut self) -> bool {
        if !self.has_unsaved_work() {
            return false;
        }
        self.end_removal_wait();
        let limit = Duration::from_secs(10);
        let _ = self.recovery.wait_for_autosave(limit);
        // First without asking the plug-ins: one that hangs could take longer
        // than the desktop gives Rusty to close.
        self.start_autosave();
        let mut written = self.recovery.wait_for_autosave(limit);
        let (revision, values) = (self.history.revision(), self.pending_plugin_values());
        self.capture_plugin_states_for_save();
        self.history.sync(&mut self.project);
        if self.history.revision() != revision || self.pending_plugin_values() != values {
            self.start_autosave();
            written = self.recovery.wait_for_autosave(limit).or(written);
        }
        if written.is_none() {
            eprintln!("Rusty could not autosave the song before quitting");
        }
        // An earlier one is better than none.
        let Some(path) = written.or_else(|| self.recovery.last_autosave_file()) else {
            return false;
        };
        self.settle_recovered_session();
        // The autosave may still play audio copied for a template.
        self.recovery.keep_instance_used_by(&path);
        true
    }

    /// Last step of quitting. Unsaved work that nobody chose to discard is
    /// still here when the desktop closed the window, the last save failed or a
    /// take (`recording`) ended just now. The session lock then stays, and the
    /// next start offers the autosave whatever song is open.
    pub(super) fn close_session(&mut self, recording: bool) {
        self.settle_take_note();
        // A take that ended just now is newer than any answer.
        let discarded = !recording && self.edits_discarded();
        let recoverable = !discarded && self.autosave_before_exit();
        if discarded {
            self.recovery.forget_autosaves(Duration::from_secs(10));
            self.recovery.takes.forget_song();
        }
        // A clean exit releases this window's lock and its template media
        // copies; a crash leaves both for the next start to sweep.
        self.discard_template_instance();
        self.flush_deferred_instance_cleanup();
        if recoverable {
            self.write_own_lock();
        } else {
            self.recovery.release_own_lock();
        }
        self.recovery.takes.finish(Duration::from_secs(5));
    }

    pub(super) fn start_autosave(&mut self) {
        self.settle_take_note();
        let values = self.pending_plugin_values();
        let snapshot = self
            .history
            .snapshot(&mut self.project)
            .with_pending_plugin_values(values.clone());
        self.recovery.set_values_being_written(values);
        let dir = self.autosave_dir();
        let keep = self.settings.autosave_keep;
        self.recovery
            .start_autosave(snapshot, self.history.revision(), dir, keep);
    }

    /// File → Recover: list this project's autosaves to choose from.
    pub(super) fn recover_autosave(&mut self) {
        let list = self.recoverable_autosaves();
        if list.is_empty() {
            self.error = Some("no autosave found for the current project".into());
            return;
        }
        self.recovery.offer_autosaves(list);
    }

    /// This session's autosaves and those earlier sessions left for the same
    /// project path. Unsaved work has no path, so it lists every unsaved
    /// session, and the folder by project name that older versions used. A
    /// folder another running window owns is left out.
    fn recoverable_autosaves(&self) -> Vec<AutosaveEntry> {
        /// Each one is read completely for its preview.
        const LISTED: usize = 10;
        let unsaved = self.project_path.is_none();
        let key = self.project_path.as_ref().map_or_else(
            || self.project.name.clone(),
            |path| path.to_string_lossy().into_owned(),
        );
        let folder = autosave_folder("", &key);
        let suffix = folder.trim_start_matches("untitled");
        let own = self.recovery.session_dir();
        let mut list: Vec<_> = std::fs::read_dir(self.recovery.autosaves_root())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|item| {
                let name = item.file_name().to_string_lossy().into_owned();
                item.path() == own
                    || name.ends_with(suffix)
                    || unsaved && name.starts_with(SESSION_FOLDER)
            })
            .map(|item| item.path())
            .filter(|dir| {
                !read_session_lock(dir)
                    .is_some_and(|lock| lock.pid != std::process::id() && lock_is_live(&lock))
            })
            .flat_map(|dir| {
                let mut files = list_autosave_files(&dir);
                files.sort_by_key(|entry| std::cmp::Reverse(entry.written));
                files.into_iter().enumerate()
            })
            .collect();
        // The newest of every session first, so that none is pushed out.
        list.sort_by_key(|(age, entry)| (*age > 0, std::cmp::Reverse(entry.written)));
        list.truncate(LISTED);
        let mut list: Vec<_> = list.into_iter().map(|(_, entry)| entry).collect();
        list.sort_by_key(|entry| std::cmp::Reverse(entry.written));
        for entry in &mut list {
            entry.preview = read_autosave_preview(&entry.path);
        }
        list
    }

    pub(super) fn recover_from(&mut self, path: PathBuf) -> bool {
        if !self.open_project_for_viewing(path.clone()) {
            return false;
        }
        if self.read_only.is_some() {
            return true;
        }
        self.project_path = None; // Save As, don't overwrite recovery file accidentally.
        self.dirty = true;
        self.write_own_lock();
        // At once, so that a crash before the first edit loses nothing, and
        // again in a minute if that fails.
        self.recovery.forget_autosaved_revision();
        self.start_autosave();
        self.status = format!("recovered {}; use save as to keep it", path.display());
        true
    }

    pub(super) fn recover_window(&mut self, ctx: &egui::Context) {
        let Some(list) = self.recovery.recover_list().map(<[_]>::to_vec) else {
            return;
        };
        let mut open = true;
        let mut chosen = None;
        let now = unix_now();
        let saved_at = self.project_saved_at();
        eg_window("recover autosave").open(&mut open).collapsible(false)
            .resizable(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
                ui.label(egui::RichText::new("newest first. only files that load as a project can be opened; a damaged file stays on disk untouched.")
                    .font(eg_mono(10.0)).color(EG_ASH));
                ui.add_space(6.0);
                for (index, entry) in list.iter().enumerate() {
                    let age = age_label(entry.written, now);
                    let size = format!("{} KB", entry.bytes.div_ceil(1024));
                    match &entry.preview {
                        Some(preview) => {
                            let newer = autosave_is_newer_than_saved(entry, saved_at);
                            let text = format!(
                                "{}  ·  {} tracks  ·  {} clips  ·  {size}  ·  {age}{}{}",
                                preview.name,
                                preview.tracks,
                                preview.clips,
                                if newer { "  ·  NEWER THAN SAVED" } else { "" },
                                if index == 0 { "  ·  NEWEST" } else { "" }
                            );
                            if ui.button(text).on_hover_text(entry.path.display().to_string()).clicked() {
                                chosen = Some(entry.path.clone());
                            }
                        }
                        None => {
                            ui.add_enabled(
                                false,
                                egui::Button::new(format!(
                                    "damaged  ·  {size}  ·  {age}{}",
                                    if index == 0 { "  ·  NEWEST" } else { "" }
                                )),
                            )
                            .on_hover_text(format!(
                                "This file does not load as a project and is not offered for recovery. It stays on disk: {}",
                                entry.path.display()
                            ));
                        }
                    }
                }
            });
        if let Some(path) = chosen {
            self.recovery.close_recover_list();
            self.new_project_request(NewProjectTarget::Autosave(path));
        } else if !open {
            self.recovery.close_recover_list();
        }
    }

    /// When the open project's file was last written, for "newer than saved".
    fn project_saved_at(&self) -> Option<u64> {
        let modified = fs::metadata(self.project_path.as_ref()?)
            .ok()?
            .modified()
            .ok()?;
        modified
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|age| age.as_secs())
    }

    pub(super) fn recover_session(&mut self, session: &StaleSession) -> bool {
        let Some(newest) = session.newest.clone() else {
            return false;
        };
        if !self.recover_from(newest.path) {
            return false;
        }
        if self.read_only.is_none() {
            self.recovery.set_recovered_from(session.clone());
        }
        true
    }

    pub(super) fn open_session_read_only(&mut self, session: &StaleSession) -> bool {
        let Some(path) = session.lock.path.clone() else {
            return false;
        };
        if !self.open_project_for_viewing(path) {
            return false;
        }
        if self.read_only.is_some() {
            // From a newer Rusty, or open in another window. Both keep the
            // session lock and have said why.
            return true;
        }
        self.read_only = Some(
            "Opened the last saved file; newer autosave work was not applied. This window is read-only."
                .into(),
        );
        self.status = READ_ONLY_HINT.into();
        // He only looks. The newer autosave is offered again at the next start,
        // and the lock that stays keeps rotation away from it.
        self.write_own_lock();
        true
    }

    fn recover_session_and_save_as(&mut self, session: StaleSession) {
        self.choose_project_to_save(move |studio, chosen| {
            if studio.recover_session_to(&session, &chosen) {
                studio.recovery.note_session_saved_as(session.dir);
            }
        });
    }

    pub(super) fn recover_session_to(&mut self, session: &StaleSession, chosen: &Path) -> bool {
        let Some(newest) = session.newest.clone() else {
            return false;
        };
        let target = match project_folder_target(chosen) {
            Ok(target) => target,
            Err(error) => {
                self.error = Some(error);
                return false;
            }
        };
        // Recovery switches projects before starting the save. The normal
        // Save exception for the current project would let the recovered
        // copy overwrite that original, even if it was opened read-only.
        if !matches!(fs::symlink_metadata(&target), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            self.error = Some("choose a new project folder for the recovered copy.".into());
            return false;
        }
        if !self.recover_from(newest.path) {
            return false;
        }
        // The file may have changed since scanning. Never write a lossy copy.
        if self.read_only.is_some() {
            return true;
        }
        self.recovery.set_recovered_from(session.clone());
        self.start_save_with_media(target, true);
        true
    }

    /// Startup recovery offers for sessions that did not close cleanly.
    pub(super) fn sessions_window(&mut self, ctx: &egui::Context) {
        if self.recovery.still_looking() {
            repaint::after(ctx, Duration::from_millis(100));
            return;
        }
        // Rows that came late do not cover a take he has started since.
        let late = self.recovery.looked_late();
        if late && self.audio_take_active() {
            return;
        }
        if !self.recovery.sessions_open() || self.recovery.sessions().is_empty() {
            return;
        }
        let id = egui::Id::new("recover session");
        let saved = ctx.data(|d| d.get_temp::<(usize, Option<egui::Id>, bool)>(id));
        let (mut index, previous, focus_row) =
            saved.unwrap_or_else(|| (0, ctx.memory(|m| m.focused()), true));
        let count = self.recovery.sessions().len();
        index = index.min(count - 1);
        let now = unix_now();
        let mut action = None;
        let mut close = false;
        if let Some(dir) = self.recovery.take_session_saved_as()
            && let Some(saved) = self
                .recovery
                .sessions()
                .iter()
                .position(|session| session.dir == dir)
        {
            index = saved;
            action = Some("saved_as");
        }
        let screen = ctx.content_rect().size();
        let width = (screen.x - 60.0).clamp(280.0, 734.0);
        let stacked = width < 610.0;
        let row_height = (screen.y - if stacked { 338.0 } else { 288.0 }).clamp(62.0, 248.0);
        let frame = egui::Frame::new()
            .inner_margin(20)
            .fill(EG_VOID)
            .stroke(Stroke::new(1.0_f32, EG_LINE2))
            .corner_radius(8);
        let modal = egui::Modal::new(id)
            .frame(frame)
            .backdrop_color(Color32::from_black_alpha(165))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                let heading = |ui: &mut egui::Ui, height, left: &str, right: &str| {
                    let rect = ui.allocate_space(Vec2::new(width, height)).1;
                    ui.painter().text(
                        rect.left_center(),
                        egui::Align2::LEFT_CENTER,
                        left,
                        eg_mono(11.0),
                        EG_ASH,
                    );
                    ui.painter().text(
                        rect.right_center(),
                        egui::Align2::RIGHT_CENTER,
                        right,
                        eg_mono(11.0),
                        EG_ASH,
                    );
                };
                let title = ui.allocate_space(Vec2::new(width, 46.0)).1;
                ui.painter().text(
                    title.left_top(),
                    egui::Align2::LEFT_TOP,
                    "RECOVER SESSION",
                    eg_display(28.0),
                    EG_BONE,
                );
                ui.painter().hline(
                    title.x_range(),
                    title.bottom(),
                    Stroke::new(1.0_f32, EG_LINE2),
                );
                let x = ui
                    .place(
                        Rect::from_min_size(
                            title.right_top() - Vec2::new(30.0, 0.0),
                            Vec2::splat(30.0),
                        ),
                        egui::Button::new(egui::RichText::new("×").color(EG_EMBER)).fill(EG_CARBON),
                    )
                    .on_hover_text("close for this run · Esc");
                close = x.clicked();
                let sessions = if count == 1 {
                    "1 SESSION".into()
                } else {
                    format!("{count} SESSIONS")
                };
                // At high scale the chosen row can scroll completely out
                // of view. Keep the action target visible while tabbing.
                if count as f32 * 62.0 > row_height {
                    let session = &self.recovery.sessions()[index];
                    let label = format!(
                        "SELECTED {} / {count} · {}",
                        index + 1,
                        session.lock.project
                    );
                    ui.add_sized(
                        [width, 28.0],
                        egui::Label::new(
                            egui::RichText::new(label)
                                .font(eg_mono(12.0))
                                .color(EG_BONE),
                        )
                        .selectable(false)
                        .truncate()
                        .halign(egui::Align::Min),
                    )
                    .on_hover_text(session.lock.path.as_ref().map_or_else(
                        || session.lock.project.clone(),
                        |path| path.display().to_string(),
                    ));
                } else {
                    heading(ui, 28.0, "PROJECT / AUTOSAVE", &sessions);
                }
                egui::ScrollArea::vertical()
                    .id_salt("startup sessions")
                    .max_height(row_height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (i, session) in self.recovery.sessions().iter().enumerate() {
                            let row = ui
                                .push_id(&session.dir, |ui| {
                                    session.recovery_row(ui, now, i == index)
                                })
                                .inner;
                            if row.clicked() {
                                index = i;
                            }
                            if row.clicked() || i == index && focus_row {
                                row.request_focus();
                            }
                        }
                    });

                let session = &self.recovery.sessions()[index];
                ui.add_space(10.0);
                let (summary, hint) = session.recovery_detail(now);
                egui::Frame::new()
                    .inner_margin(11)
                    .stroke(Stroke::new(1.0_f32, EG_LINE))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(width - 24.0, 44.0));
                        ui.label(
                            egui::RichText::new(summary)
                                .font(eg_display(15.0))
                                .color(session.recovery_status().1),
                        );
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new(hint).font(eg_ui(14.0)).color(EG_BONE));
                    });
                heading(
                    ui,
                    38.0,
                    "DISMISS · THIS RUN ONLY",
                    if session.live {
                        ""
                    } else {
                        "DISCARD · KEEPS AUTOSAVES"
                    },
                );
                let mut key = |ui: &mut egui::Ui, label: &str, size, what| {
                    let primary = what == "recover";
                    let style = if primary {
                        EgKeyStyle::Primary
                    } else {
                        EgKeyStyle::Toggle
                    };
                    let r = ui
                        .push_id((&session.dir, what), |ui| {
                            eg_key(ui, what, Vec2::new(size, 34.0), label, primary, style)
                        })
                        .inner;
                    if r.has_focus() {
                        ui.painter().rect_stroke(
                            r.rect.expand(2.0),
                            4,
                            Stroke::new(2.0_f32, EG_COBALT),
                            egui::StrokeKind::Outside,
                        );
                    }
                    if r.clicked() {
                        action = Some(what);
                    }
                };
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    if !session.live {
                        key(ui, "DISCARD", 92.0, "discard");
                    }
                    key(ui, "DISMISS", 92.0, "dismiss");
                    let read = session.can_open_saved();
                    let recover = session.can_recover();
                    let right = if read { 128.0 } else { 0.0 }
                        + if session.can_save_as() { 158.0 } else { 0.0 }
                        + if recover { 92.0 } else { 0.0 };
                    if stacked {
                        ui.end_row();
                    } else {
                        ui.add_space((ui.available_size_before_wrap().x - right).max(0.0));
                    }
                    if read {
                        key(ui, "OPEN READ-ONLY", 120.0, "read_only");
                    }
                    if session.can_save_as() {
                        key(ui, "RECOVER & SAVE AS…", 150.0, "save_as");
                    }
                    if recover {
                        key(
                            ui,
                            if session.can_save_as() {
                                "RECOVER"
                            } else {
                                "VIEW COPY"
                            },
                            92.0,
                            "recover",
                        );
                    }
                });
            });
        close |= modal.is_top_modal
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        // Nor does a copy replace what he has changed while it was made.
        if late
            && self.dirty
            && self.history.can_undo()
            && matches!(action, Some("recover" | "save_as" | "read_only"))
        {
            self.error =
                Some("save your changes first. this offer is back at the next start.".into());
            action = None;
        }
        if !close && let Some(what) = action {
            let session = self.recovery.sessions()[index].clone();
            // Return to the editor after opening a project. A second action
            // must never replace a recovered, unsaved copy. Other sessions
            // keep their locks. Cancel and failed opens leave the row intact.
            let opened = match what {
                "recover" => self.recover_session(&session),
                "save_as" => {
                    self.recover_session_and_save_as(session.clone());
                    false
                }
                "saved_as" => true,
                "read_only" => self.open_session_read_only(&session),
                _ => false,
            };
            if opened || matches!(what, "discard" | "dismiss") {
                if what == "discard" {
                    self.discard_session(&session);
                }
                self.recovery.remove_session(index);
                close = opened || self.recovery.sessions().is_empty();
            }
        }
        if close {
            self.recovery.close_sessions();
            ctx.data_mut(|d| d.remove::<(usize, Option<egui::Id>, bool)>(id));
            ctx.memory_mut(|m| {
                if let Some(target) = previous {
                    m.request_focus(target);
                } else if let Some(focused) = m.focused() {
                    m.surrender_focus(focused);
                }
            });
        } else {
            ctx.data_mut(|d| d.insert_temp(id, (index, previous, action.is_some())));
        }
    }

    /// File → Save as Template / File → New from Template dialog.
    pub(super) fn template_window(&mut self, ctx: &egui::Context) {
        let Some(mut ui_state) = self.templates.dialog() else {
            return;
        };
        let mut open = true;
        let mut close = false;
        eg_window(match ui_state.mode {
            TemplateMode::Save => "save as template",
            TemplateMode::New => "new from template",
        })
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(420.0)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            match ui_state.mode {
                TemplateMode::Save => {
                    ui.label(
                        egui::RichText::new("a template keeps this setup with copies of its media. saving the same name twice is refused, never overwritten.")
                            .font(eg_mono(10.0))
                            .color(EG_ASH),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("name");
                        close = name_field(ui, "template name", &mut ui_state.name, "template name", 260.0);
                        if ui.add_enabled(!ui_state.name.trim().is_empty(), egui::Button::new("save")).clicked() {
                            close = true;
                        }
                    });
                }
                TemplateMode::New => {
                    if ui_state.entries.is_empty() {
                        ui.label(
                            "no templates yet. use file > save as template to make one from this project.",
                        );
                    }
                    for (index, entry) in ui_state.entries.iter().enumerate() {
                        let text = if self.settings.default_template == entry.slug {
                            format!("{}  ·  default", entry.name.to_lowercase())
                        } else {
                            entry.name.clone()
                        };
                        if ui.button(text)
                            .on_hover_text(entry.project.display().to_string())
                            .clicked()
                        {
                            ui_state.selected = Some(index);
                            close = true;
                        }
                    }
                }
            }
            if let Some(error) = &ui_state.error {
                ui.add_space(4.0);
                ui.label(egui::RichText::new(error).color(EG_EMBER));
            }
        });
        if close {
            match ui_state.mode {
                TemplateMode::Save => match self.save_as_template(&ui_state.name) {
                    Ok(_) => self.templates.close_dialog(),
                    Err(error) => {
                        ui_state.error = Some(error);
                        self.templates.keep_dialog(ui_state);
                        ask_for_the_name_again(ctx, "template name");
                    }
                },
                TemplateMode::New => {
                    if let Some(index) = ui_state.selected
                        && let Some(template) = ui_state.entries.get(index).cloned()
                    {
                        self.templates.close_dialog();
                        self.new_project_request(NewProjectTarget::Template(template));
                    } else {
                        self.templates.close_dialog();
                    }
                }
            }
        } else if !open || ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.templates.close_dialog();
        } else {
            self.templates.keep_dialog(ui_state);
        }
    }

    pub(super) fn open_template_save(&mut self) {
        self.templates.open_save(&self.project.name);
    }

    pub(super) fn ensure_safe_save_target(&self, path: &Path) -> Result<(), String> {
        if !crate::is_native_project_path(path) {
            return Err("save rusty projects with the .rusty extension.".into());
        }
        if path.exists() && !self.is_current_file(path) && !self.saves_to(path) {
            return Err(format!(
                "destination already contains a project: {}. choose a new project folder.",
                path.display()
            ));
        }
        Ok(())
    }
}

pub(super) fn project_folder_target(chosen: &Path) -> Result<PathBuf, String> {
    if !crate::is_native_project_path(chosen) {
        return Err("save rusty projects with the .rusty extension.".into());
    }
    let parent = chosen
        .parent()
        .ok_or_else(|| "project path has no parent directory".to_owned())?;
    let filename = chosen
        .file_name()
        .ok_or_else(|| "project path has no file name".to_owned())?;
    let stem = chosen
        .file_stem()
        .ok_or_else(|| "project path has no project name".to_owned())?;
    let already_in_project_folder = parent.file_name() == Some(stem);
    let directory = if already_in_project_folder {
        parent.to_path_buf()
    } else {
        parent.join(stem)
    };
    Ok(directory.join(filename))
}

#[cfg(test)]
#[path = "studio_persistence_tests.rs"]
mod persistence_tests;
