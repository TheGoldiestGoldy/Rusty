// SPDX-License-Identifier: GPL-3.0-or-later
// Durable project saves and recoverable background snapshots. No project
// or audio data is overwritten until a complete temporary file is synced.
use std::io::Write;
use std::hash::{Hash,Hasher};
use std::sync::mpsc as autosave_mpsc;
use std::time::Instant;

fn atomic_save_project(path:&Path, bytes:&[u8])->Result<(),String> {
    let Some(dir)=path.parent() else {return Err("project path has no parent directory".into())};
    let timestamp=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_err(|e|e.to_string())?.as_nanos();
    let filename=path.file_name().unwrap_or_default().to_string_lossy();
    let tmp=dir.join(format!(".{filename}.{}.{}.tmp",std::process::id(),timestamp));
    let result=(||->Result<(),String>{
        let mut file=std::fs::OpenOptions::new()
            .write(true).create_new(true).open(&tmp)
            .map_err(|e|format!("create save tempfile {}: {e}",tmp.display()))?;
        file.write_all(bytes).map_err(|e|format!("write save tempfile: {e}"))?;
        file.sync_all().map_err(|e|format!("sync save tempfile: {e}"))?;
        drop(file);
        std::fs::rename(&tmp,path).map_err(|e|format!("Commit project save: {e}"))?;
        // Persist the new name too, or a power cut can bring back the old
        // file. The save itself is complete, and some network filesystems
        // cannot sync a folder, so a failure here is only reported.
        if let Err(error)=crate::project_media::sync_directory(dir) {
            eprintln!("Rusty saved the file, but could not sync its folder: {error}");
        }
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
    impulse_rewrites: Vec<(PathBuf, PathBuf)>,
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
    /// Project summary when the file loads completely. `None` means the
    /// candidate is damaged or foreign: it stays on disk and is never
    /// offered as a restore and never deleted by rotation.
    preview: Option<AutosavePreview>,
}

/// What a valid autosave holds, so the recovery window can preview it before
/// anything is replaced.
#[derive(Clone, Debug, PartialEq)]
struct AutosavePreview {
    read_only: bool,
    name: String,
    tracks: usize,
    clips: usize,
}

/// The app data folder (~/.local/share/rustie). None in unit tests so they
/// never touch the real user profile.
fn default_state_root() -> Option<PathBuf> {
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
fn default_templates_root() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    std::env::var_os("HOME").map(|home| {
        PathBuf::from(home).join("Music/Rusty/User Library/Templates")
    })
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

/// Timestamped Rusty autosaves in `dir`, newest first, with a preview only
/// when the file loads completely. Damaged files are listed (so they can be
/// reported) and are never deleted.
fn list_autosaves(dir: &Path) -> Vec<AutosaveEntry> {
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
fn autosave_is_newer_than_saved(entry: &AutosaveEntry, saved_at: Option<u64>) -> bool {
    saved_at.is_some_and(|saved| entry.written > saved)
}

/// The newest candidate that actually loads.
fn newest_valid_autosave(entries: &[AutosaveEntry]) -> Option<&AutosaveEntry> {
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
fn rotate_autosaves_protecting(dir: &Path, keep: usize, protect: Option<&Path>) {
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

fn write_autosave(dir: &Path, bytes: &[u8], now: u64, keep: usize) -> Result<PathBuf, String> {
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
struct TemplateEntry {
    /// Folder name, also the stable value stored in preferences.
    slug: String,
    /// Display name from the template's project file.
    name: String,
    project: PathBuf,
}

/// A stable folder name for a template. Letters, digits, `-` and `_` survive;
/// every other run of characters becomes one `-`.
fn template_slug(name: &str) -> String {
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
fn list_templates(root: &Path) -> Vec<TemplateEntry> {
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
fn saved_file_is_independent_of(saved: &Path, dir: &Path) -> bool {
    let Ok(bytes) = std::fs::read(saved) else { return false };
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
fn sweep_stale_template_instances(templates_root: &Path, keep: &[PathBuf]) -> usize {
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
fn project_file_media(path: &Path) -> Vec<PathBuf> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| daw_core::load_project_bytes(&bytes).ok())
        .map(|loaded| crate::project_media::referenced_paths(&loaded.project))
        .unwrap_or_default()
}

/// Which template dialog is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TemplateMode {
    Save,
    New,
}

/// File → Save as Template / New from Template dialog state.
#[derive(Clone, Debug)]
struct TemplateUi {
    mode: TemplateMode,
    name: String,
    entries: Vec<TemplateEntry>,
    selected: Option<usize>,
    error: Option<String>,
}

/// What a running Rusty writes beside its autosaves. A lock whose process is
/// gone marks a session that did not close cleanly.
#[derive(Clone, Debug, PartialEq)]
struct SessionLock {
    pid: u32,
    /// `/proc/<pid>/stat` start time: PIDs are reused, start times are not.
    start_time: u64,
    project: String,
    path: Option<PathBuf>,
    written: u64,
}

impl SessionLock {
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "pid": self.pid,
            "start_time": self.start_time,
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
            project: value.get("project")?.as_str()?.to_string(),
            path: value.get("path").and_then(|p| p.as_str()).map(PathBuf::from),
            written: value.get("written")?.as_u64()?,
        })
    }
}

/// A session found at startup that this window does not own.
#[derive(Clone, Debug, PartialEq)]
struct StaleSession {
    dir: PathBuf,
    lock: SessionLock,
    /// Newest autosave that still loads, if any.
    newest: Option<AutosaveEntry>,
    /// An older valid copy was selected because a newer file did not load.
    newer_damaged: bool,
    /// True when the writing process is still running.
    live: bool,
}

impl StaleSession {
    /// Recovering would replace work a live writer still owns.
    fn can_recover(&self) -> bool {
        !self.live && self.newest.is_some()
    }

    fn can_open_saved(&self) -> bool {
        self.lock.path.as_ref().is_some_and(|path| path.is_file())
    }

    fn can_save_as(&self) -> bool {
        self.can_recover() && !self.newest.as_ref().and_then(|e| e.preview.as_ref()).is_some_and(|p| p.read_only)
    }

    fn recovery_status(&self) -> (&'static str, Color32) {
        if self.live {
            ("still open", EG_BONE)
        } else if self.newest.is_none() {
            ("no valid copy", EG_AMBER)
        } else if self.newer_damaged {
            ("newest damaged", EG_AMBER)
        } else {
            ("interrupted", EG_EMBER_HI)
        }
    }

    fn recovery_detail(&self, now: u64) -> (String, &'static str) {
        if self.live {
            return ("open in another window".into(), if self.can_open_saved() {
                "open the saved project read-only. the other window keeps its session."
            } else {
                "the other window keeps its session. there is no saved file to open."
            });
        }
        let Some((entry, preview)) = self.newest.as_ref().and_then(|e| Some((e, e.preview.as_ref()?))) else {
            return ("no autosave can be opened".into(), "the files stay on disk. dismiss this offer or discard the closed session.");
        };
        if preview.read_only {
            return (if self.newer_damaged {
                "earlier valid autosave · newer Rusty version".into()
            } else {
                "newer Rusty version".into()
            }, "this copy opens read-only. use a newer Rusty to recover all fields.");
        }
        let counts = format!("{} tracks · {} clips", preview.tracks, preview.clips);
        if self.newer_damaged {
            (format!("earlier valid autosave · {} · {counts}", age_label(entry.written, now)),
             "recover opens the earlier copy. the damaged file stays on disk.")
        } else {
            (format!("{counts} · newest valid autosave"),
             "recover opens an unsaved copy. the original project stays untouched.")
        }
    }

    fn recovery_row(&self, ui: &mut egui::Ui, now: u64, selected: bool) -> egui::Response {
        let path = self.lock.path.as_ref().map_or_else(
            || "no saved project".to_string(), |p| p.display().to_string());
        let short_path = std::env::var_os("HOME").and_then(|home| {
            let tail = self.lock.path.as_ref()?.strip_prefix(home).ok()?;
            Some(format!("~/{}", tail.display()))
        });
        let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 62.0), Sense::click());
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_ui(|ui| {
                ui.label(&self.lock.project);
                ui.label(&path);
                if let Some(preview) = self.newest.as_ref().and_then(|entry| entry.preview.as_ref()) {
                    ui.label(format!("autosave · {} · {} tracks · {} clips", preview.name, preview.tracks, preview.clips));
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
        painter.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0_f32, EG_LINE));
        if selected || response.has_focus() {
            let ink = if response.has_focus() && !selected { EG_BONE } else { EG_COBALT };
            painter.rect_stroke(rect, 0, Stroke::new(2.0_f32, ink), egui::StrokeKind::Inside);
        }
        let y = rect.center().y;
        let x = rect.left() + 14.0;
        painter.text(Pos2::new(x, y), egui::Align2::LEFT_CENTER, if selected { "▶" } else { "○" },
            eg_ui(13.0), if selected { EG_COBALT } else { EG_ASH });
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
        line(self.lock.project.clone(), y - 20.0, eg_display(16.0), EG_BONE);
        line(short_path.unwrap_or(path), y + 3.0, eg_mono(12.0), EG_ASH);
        painter.text(Pos2::new(status_x, y - if narrow { 10.0 } else { 0.0 }),
            egui::Align2::LEFT_CENTER, status, eg_mono(12.0), ink);
        let written = self.newest.as_ref().map_or(self.lock.written, |entry| entry.written);
        painter.text(Pos2::new(rect.right() - 12.0, y + if narrow { 10.0 } else { 0.0 }),
            egui::Align2::RIGHT_CENTER, age_label(written, now), eg_mono(12.0), EG_BONE);
        response
    }
}

/// Field 22 of `/proc/<pid>/stat` (start time in clock ticks). The command
/// name is in parentheses and may contain spaces, so parse after the last `)`.
fn process_start_time(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.get(stat.rfind(')')? + 1..)?;
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// Best effort: a lock is written for crash detection, never for correctness.
fn write_session_lock(dir: &Path, project: &str, path: Option<&Path>) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| format!("Create session folder: {error}"))?;
    // Without /proc a lock could never be told from a dead one, so none is
    // written rather than risk offering a live window's work for recovery.
    let start_time = process_start_time(std::process::id())
        .ok_or("process start time is unavailable")?;
    let lock = SessionLock {
        pid: std::process::id(),
        start_time,
        project: project.to_string(),
        path: path.map(Path::to_path_buf),
        written: unix_now(),
    };
    let bytes = serde_json::to_vec_pretty(&lock.to_json()).map_err(|error| error.to_string())?;
    atomic_save_project(&dir.join("session.lock"), &bytes)
}

fn read_session_lock(dir: &Path) -> Option<SessionLock> {
    let bytes = std::fs::read(dir.join("session.lock")).ok()?;
    SessionLock::from_json(&serde_json::from_slice(&bytes).ok()?)
}

/// A lock is live only when its exact process (PID and start time) still
/// runs, so a recycled PID is correctly treated as a dead owner.
fn lock_is_live(lock: &SessionLock) -> bool {
    process_start_time(lock.pid) == Some(lock.start_time)
}

/// True when `dir` holds a lock written by this very process.
fn lock_is_ours(dir: &Path) -> bool {
    read_session_lock(dir).is_some_and(|lock| {
        lock.pid == std::process::id()
            && process_start_time(lock.pid).is_some_and(|start| start == lock.start_time)
    })
}

/// True when `dir` holds a lock that some other process (or an earlier run
/// of this PID) wrote.
fn lock_is_foreign(dir: &Path) -> bool {
    read_session_lock(dir).is_some() && !lock_is_ours(dir)
}

/// Sessions in the autosave root that this window does not own, newest first.
fn scan_sessions(root: &Path) -> Vec<StaleSession> {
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
        let newest = newest_valid_autosave(&entries).cloned();
        sessions.push(StaleSession {
            newer_damaged: newest.is_some() && entries.first().is_some_and(|e| e.preview.is_none()),
            dir,
            lock,
            newest,
            live,
        });
    }
    sessions.sort_by_key(|session| std::cmp::Reverse(session.lock.written));
    sessions
}

impl Studio {
    /// Folder holding every project's autosaves and session locks.
    fn autosaves_root(&self) -> PathBuf {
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

    /// Publish this window's ownership of the current project. Called after a
    /// project is installed, saved or autosaved; a failed lock never blocks
    /// the project write.
    fn write_own_lock(&mut self) {
        if self.state_root.is_none() {
            return;
        }
        let dir = self.autosave_dir();
        if self.current_lock_dir.as_ref().is_some_and(|current| *current != dir)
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
            return;
        }
        match write_session_lock(&dir, &self.project.name, self.project_path.as_deref()) {
            Ok(()) => self.current_lock_dir = Some(dir),
            Err(error) => self.status = format!("Session lock not written: {error}"),
        }
    }

    /// A clean shutdown releases only the lock this window wrote.
    fn release_own_lock(&mut self) {
        if let Some(dir) = self.current_lock_dir.take()
            && lock_is_ours(&dir)
        {
            let _ = std::fs::remove_file(dir.join("session.lock"));
        }
    }

    /// Remove the stale lock of a session the user just recovered or opened,
    /// then claim the folder. Only the exact lock that was offered, with a dead
    /// owner, is removed; a live owner's lock or a newer one is never touched.
    fn release_stale_lock(&mut self, session: &StaleSession) {
        if !lock_is_live(&session.lock)
            && read_session_lock(&session.dir).as_ref() == Some(&session.lock)
        {
            let _ = std::fs::remove_file(session.dir.join("session.lock"));
        }
        self.write_own_lock();
    }

    /// Whether this save collects media into the project. A project made
    /// from a template owns copies in the template's instance folder; the
    /// in-memory project keeps pointing at them (so playback and undo keep
    /// working), so every save that still references that folder collects, and
    /// the first save always does, instead of asking. The saved file therefore
    /// never points into a folder that is not part of the project.
    fn wants_media_copy(&self, first_save: bool) -> bool {
        if let Some(root) = &self.templates_root {
            // Any template instance folder counts, including one a recovered
            // autosave names: the next start-up sweep may remove it.
            let instances = root.join(".instances");
            let referenced = crate::project_media::referenced_paths(&self.project)
                .iter()
                .any(|path| path.starts_with(&instances));
            if referenced || (first_save && self.template_instance.is_some()) {
                return true;
            }
        }
        first_save && ask_copy_media_into_project()
    }

    fn refresh_templates(&mut self) {
        self.template_scans += 1;
        self.templates = self
            .templates_root
            .as_deref()
            .map(list_templates)
            .unwrap_or_default();
    }

    fn project_save_in_progress(&mut self) -> bool {
        if self.save_job.is_none() {
            return false;
        }
        self.error = Some("still saving the project; try again when the save finishes.".into());
        true
    }

    /// File → New Project and the explicit demo entry. A running take blocks
    /// the transition; unsaved work gets a save / discard / cancel prompt
    /// instead of being thrown away.
    fn new_project_request(&mut self, target: NewProjectTarget) {
        if self.new_project_prompt.is_some() {
            return;
        }
        self.pending_empty_lane_seek = None;
        if self.audio_take_active() {
            self.error = Some("finish the active take before starting a new project.".into());
            return;
        }
        if self.project_save_in_progress() {
            return;
        }
        if self.dirty {
            self.new_project_prompt = Some(target);
        } else {
            self.perform_new_project(target);
        }
    }

    /// After a successful save: start the New Project that was waiting, but
    /// only if no edit arrived while the save was writing.
    fn complete_pending_new_project(&mut self) {
        let Some(target) = self.pending_after_save.take() else {
            return;
        };
        if self.dirty {
            self.error = Some(
                "new project cancelled: edits arrived while saving and are still unsaved.".into(),
            );
            return;
        }
        self.perform_new_project(target);
    }

    fn perform_new_project(&mut self, target: NewProjectTarget) {
        // A mapped record control can start a take while the modal is open.
        if self.audio_take_active() {
            self.error = Some("finish the active take before starting a new project.".into());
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
        }
    }

    /// Install a fresh unsaved project through the same path as a saved one,
    /// then drop every gesture, job and meter that belonged to the project it
    /// replaced. Configuration (devices, settings, templates) is untouched.
    fn install_unsaved_project(&mut self, project: Project) -> bool {
        if !self.install_project_at(None, project, HashMap::new(), Vec::new()) {
            return false;
        }
        self.write_own_lock();
        true
    }

    /// The unsaved-work prompt for New Project. Save waits for the real save
    /// result, so a failed or cancelled save keeps every edit and autosave.
    fn new_project_window(&mut self, ctx: &egui::Context) {
        let Some(target) = self.new_project_prompt.as_ref() else {
            return;
        };
        let mut choice = None;
        egui::Modal::new(egui::Id::new("new_project_prompt")).show(ctx, |ui| {
            ui.set_min_width(380.0);
            ui.label(
                egui::RichText::new("unsaved changes")
                    .font(eg_display(15.0))
                    .color(EG_BONE),
            );
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(format!(
                    "save \"{}\" before opening {}?",
                    self.project.name,
                    match target {
                        NewProjectTarget::Blank => "a new project",
                        NewProjectTarget::Demo => "the demo song",
                        NewProjectTarget::Template(template) => &template.name,
                    }
                ))
                .font(eg_mono(10.5))
                .color(EG_ASH),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .add(egui::Button::new("save"))
                    .help("SAVE", "save this project, then start the new one.")
                    .clicked()
                {
                    choice = Some("save");
                }
                if ui
                    .add(egui::Button::new("discard"))
                    .help("DISCARD", "leave these edits unsaved. the recovery autosave stays on disk.")
                    .clicked()
                {
                    choice = Some("discard");
                }
                if ui
                    .add(egui::Button::new("cancel"))
                    .help("CANCEL", "keep this project and every edit.")
                    .clicked()
                {
                    choice = Some("cancel");
                }
            });
        });
        if choice.is_none() && ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            choice = Some("cancel");
        }
        match choice {
            Some("save") => {
                self.pending_after_save = self.new_project_prompt.take();
                self.save_project(false);
                if self.save_job.is_none() {
                    // The picker was cancelled or the save was refused.
                    self.pending_after_save = None;
                }
            }
            Some("discard") => {
                if let Some(target) = self.new_project_prompt.take() {
                    self.perform_new_project(target);
                }
            }
            Some("cancel") => self.new_project_prompt = None,
            _ => {}
        }
    }

    /// Startup: a configured default template replaces the empty project when
    /// no project was opened from the command line.
    fn open_default_template_if_set(&mut self) {
        if self.project_path.is_some() || self.settings.default_template.is_empty() {
            return;
        }
        self.refresh_templates();
        let slug = self.settings.default_template.clone();
        let Some(template) = self.template_by_slug(&slug) else {
            return;
        };
        if let Err(error) = self.instantiate_template(&template) {
            self.error = Some(format!("Default template: {error}"));
        }
    }

    fn template_by_slug(&self, slug: &str) -> Option<TemplateEntry> {
        self.templates.iter().find(|entry| entry.slug == slug).cloned()
    }

    /// File → Save as Template. The template owns copies of the media, so
    /// later edits to the project or its source files cannot change it.
    fn save_as_template(&mut self, name: &str) -> Result<TemplateEntry, String> {
        let root = self
            .templates_root
            .clone()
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
            let mut project = self.history.snapshot(&mut self.project).to_project();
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
        self.refresh_templates();
        self.status = format!("Saved template \"{}\"", template.name);
        Ok(template)
    }

    /// File → New from Template: a fresh unsaved project with its own media
    /// copies and its own object IDs. The template itself is only read.
    fn instantiate_template(&mut self, template: &TemplateEntry) -> Result<(), String> {
        if self.audio_take_active() {
            return Err("finish the active take before opening a template.".into());
        }
        if self.new_project_prompt.is_some() {
            return Err("finish the new project prompt before opening a template.".into());
        }
        if self.save_job.is_some() {
            return Err("still saving the project; try again when the save finishes.".into());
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
                    return Err(format!(
                        "Template media is missing: {}",
                        source.display()
                    ));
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
        self.template_instance = Some(instance);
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

    /// Delete the media copies made for an instantiated template once nothing
    /// can need them: the project was never saved, or its saved file exists
    /// and does not mention the folder (every save of such a project collects
    /// its media, so a healthy saved file never does). When that cannot be
    /// shown the folder is kept and a later start-up sweep removes it after
    /// this process is gone.
    fn discard_template_instance(&mut self) {
        let Some(dir) = self.template_instance.take() else { return };
        let safe = match &self.project_path {
            None => true,
            Some(saved) => saved_file_is_independent_of(saved, &dir),
        };
        if !safe {
            return;
        }
        if self.save_job.is_some() {
            // A collecting save may still be copying out of this folder.
            self.deferred_instance_cleanup.push(dir);
        } else {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// At start-up, remove template folders that no window or autosave needs.
    fn sweep_template_instances(&self) {
        let Some(root) = &self.templates_root else { return };
        // Reading every autosave is only worth it when something may go.
        let any = std::fs::read_dir(root.join(".instances"))
            .is_ok_and(|mut folders| folders.next().is_some());
        if any {
            sweep_stale_template_instances(root, &autosaved_media(&self.autosaves_root()));
        }
    }

    /// Run cleanups that waited for a save to finish.
    fn flush_deferred_instance_cleanup(&mut self) {
        if self.save_job.is_none() {
            for dir in self.deferred_instance_cleanup.drain(..) {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    /// Folder holding this project's rotating autosaves.
    fn autosave_dir(&self) -> PathBuf {
        let base = self.autosaves_root();
        let name = self
            .project
            .name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(28)
            .collect::<String>();
        let name = if name.is_empty() { "untitled" } else { &name };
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
            self.error = Some(format!("{reason} save did not overwrite it."));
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
                    let original_impulses: Vec<_> =
                        crate::project_media::impulse_paths(&project).map(Path::to_path_buf).collect();
                    if !collect_media {
                        crate::project_media::collect_required_impulses(&mut project, &target, &mut previous)?;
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
                    crate::project_media::ensure_portable_impulses(&project)?;
                    let impulse_rewrites = original_impulses.into_iter()
                        .zip(crate::project_media::impulse_paths(&project))
                        .map(|(old, path)| (old, directory.join(path)))
                        .filter(|(old, new)| old != new)
                        .collect();
                    let mut portable_snapshot = ProjectSnapshot::new(&project);
                    portable_snapshot.relativize_frozen_renders(directory);
                    let bytes = portable_snapshot
                        .to_json(true)
                        .map_err(|error| format!("serialize project: {error}"))?;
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
                    })
                });
            let _ = tx.send(result);
        });
        self.status = format!("saving {}…", path.display());
        self.save_job = Some(SaveJob { path, revision: self.history.revision(),
            started: Instant::now(), rx });
    }

    fn finish_save(&mut self, job: SaveJob, result: Result<SaveResult, String>) {
        match result {
            Ok(result) => {
                if self.project_path.as_ref() != Some(&job.path) { self.read_only = None; }
                self.project_path = Some(job.path.clone());
                // A user edit may arrive between starting the save and this
                // frame's history observation. Record it before relocation.
                self.history.sync(&mut self.project);
                self.history.relocate_impulses(&mut self.project, &result.impulse_rewrites);
                self.status = if result.collected {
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
                    format!("saved {} ({} kb, {} ms)", job.path.display(),
                        result.project_bytes.div_ceil(1024), job.started.elapsed().as_millis())
                };
                let mut save_warnings = Vec::new();
                if let Some(warning) = &result.manifest_warning {
                    save_warnings.push(format!(
                        "project saved, but its media manifest was left untouched: {warning}"
                    ));
                }
                if !result.skipped_media.is_empty() {
                    save_warnings.push(format!(
                        "project saved; {} media file(s) could not be read and kept their last identity: {}",
                        result.skipped_media.len(),
                        result.skipped_media.join("; ")
                    ));
                }
                if !save_warnings.is_empty() {
                    self.error = Some(save_warnings.join(" "));
                }
                // Edits made while the thread wrote stay unsaved.
                if self.history.revision() == job.revision { self.dirty = false; }
                // The instance folder is kept: the open project may still
                // point at its copies until it is reopened from the saved file.
                self.write_own_lock();
                self.complete_pending_new_project();
            }
            Err(error) => {
                self.pending_after_save = None;
                self.status = "operation failed".into();
                self.error = Some(error);
            }
        }
    }

    fn poll_save(&mut self, ctx: &egui::Context) {
        self.flush_deferred_instance_cleanup();
        let Some(job) = &self.save_job else { return };
        match job.rx.try_recv() {
            Ok(result) => {
                let job = self.save_job.take().expect("checked above");
                self.finish_save(job, result);
            }
            Err(autosave_mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(30)),
            Err(autosave_mpsc::TryRecvError::Disconnected) => {
                self.save_job = None;
                self.pending_after_save = None;
                self.error = Some("save stopped unexpectedly; the previous file is unchanged".into());
            }
        }
    }

    /// Block until a running save finishes (quit, tests).
    fn wait_for_save(&mut self) {
        let Some(job) = self.save_job.take() else { return };
        let result = job.rx.recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|_| Err("save did not finish".into()));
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
                    Ok(_) => {
                        self.autosaved_revision = revision;
                        self.write_own_lock();
                    }
                    Err(err) => self.error = Some(format!("autosave warning: {err}")),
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
        self.start_autosave();
        ctx.request_repaint_after(Duration::from_millis(50));
    }

    /// Quitting ends a running take. Its file is safe, but its place in the
    /// song is not saved yet, so leave an autosave that Recover can open.
    /// Returns whether it was written.
    fn autosave_take_before_exit(&mut self) -> bool {
        if !self.dirty {
            return false;
        }
        let limit = Duration::from_secs(10);
        if let Some(running) = self.autosave_job.take() {
            let _ = running.rx.recv_timeout(limit);
        }
        self.start_autosave();
        let saved = self.autosave_job.take().map(|job| job.rx.recv_timeout(limit));
        let Some(Ok(Ok(path))) = saved else {
            eprintln!("Rusty could not autosave the song before quitting");
            return false;
        };
        // The autosave may still play audio copied for a template. Keep that
        // folder; the start-up sweep removes it once no autosave needs it.
        if let Some(dir) = &self.template_instance
            && project_file_media(&path).iter().any(|used| used.starts_with(dir))
        {
            self.template_instance = None;
        }
        true
    }

    /// Last step of quitting. `recording` says a take was running, so its place
    /// in the song exists only in an autosave: the session lock then stays, and
    /// the next start offers to recover it whatever song is open.
    fn close_session(&mut self, recording: bool) {
        let recoverable = recording && self.autosave_take_before_exit();
        // A clean exit releases this window's lock and its template media
        // copies; a crash leaves both for the next start to sweep.
        self.discard_template_instance();
        self.flush_deferred_instance_cleanup();
        if recoverable {
            self.write_own_lock();
        } else {
            self.release_own_lock();
        }
    }

    fn start_autosave(&mut self) {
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
            let result = (|| {
                let mut project = snapshot.to_project();
                if crate::project_media::impulse_paths(&project).next().is_none() {
                    return snapshot.to_json(false)
                        .and_then(|data| write_autosave(&dir, &data, unix_now(), keep));
                }
                std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
                let autosave = dir.join("autosave.rusty");
                let mut manifest = crate::project_media::read_manifest(&autosave)?;
                crate::project_media::collect_required_impulses(&mut project, &autosave, &mut manifest)?;
                crate::project_media::rewrite_project_references(
                    &mut project, &autosave, &HashMap::new(),
                )?;
                crate::project_media::ensure_portable_impulses(&project)?;
                let data = ProjectSnapshot::new(&project).to_json(false)?;
                crate::project_media::write_manifest_atomic(&autosave, &manifest)?;
                write_autosave(&dir, &data, unix_now(), keep)
            })();
            let _ = tx.send(result);
        });
    }

    /// File → Recover: list this project's autosaves to choose from.
    fn recover_autosave(&mut self){
        let list=list_autosaves(&self.autosave_dir());
        if list.is_empty(){
            self.error=Some("no autosave found for the current project".into());return;
        }
        self.recover_list=Some(list);
    }

    fn recover_from(&mut self, path: PathBuf) -> bool {
        if !self.open_project_for_viewing(path.clone()) {
            return false;
        }
        if self.read_only.is_some() {
            return true;
        }
        self.project_path = None; // Save As, don't overwrite recovery file accidentally.
        self.dirty = true;
        self.write_own_lock();
        self.status = format!("recovered {}; use save as to keep it", path.display());
        true
    }

    fn recover_window(&mut self, ctx: &egui::Context) {
        let Some(list) = self.recover_list.clone() else { return };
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
            self.recover_list = None;
            self.recover_from(path);
        } else if !open {
            self.recover_list = None;
        }
    }

    /// When the open project's file was last written, for "newer than saved".
    fn project_saved_at(&self) -> Option<u64> {
        let modified = fs::metadata(self.project_path.as_ref()?).ok()?.modified().ok()?;
        modified
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|age| age.as_secs())
    }

    /// Startup: list sessions whose lock this window does not own. A live
    /// writer is only offered read-only access; a dead owner can be recovered.
    fn refresh_sessions(&mut self) {
        if self.state_root.is_none() {
            return;
        }
        let root = self.autosaves_root();
        self.pending_sessions = scan_sessions(&root);
        self.show_sessions = !self.pending_sessions.is_empty();
    }

    fn recover_session(&mut self, session: &StaleSession) -> bool {
        let Some(newest) = session.newest.clone() else { return false };
        if !self.recover_from(newest.path) {
            return false;
        }
        if self.read_only.is_none() {
            self.release_stale_lock(session);
        }
        true
    }

    fn open_session_read_only(&mut self, session: &StaleSession) -> bool {
        let Some(path) = session.lock.path.clone() else { return false };
        if self.open_project_for_viewing(path) {
            if self.read_only.is_some() {
                return true; // Keep the newer-version warning and session lock.
            }
            self.read_only = Some(if session.live {
                "This project is still open in another Rusty window. This window is read-only."
                    .into()
            } else {
                "Opened the last saved file; newer autosave work was not applied. This window is read-only."
                    .into()
            });
            self.status = "Opened read-only • use Save As for a separate copy".into();
            self.release_stale_lock(session);
            return true;
        }
        false
    }

    fn recover_session_and_save_as(&mut self, session: &StaleSession) -> bool {
        let Some(chosen) = Self::pick_path(true, false) else { return false };
        self.recover_session_to(session, &chosen)
    }

    fn recover_session_to(&mut self, session: &StaleSession, chosen: &Path) -> bool {
        let Some(newest) = session.newest.clone() else { return false };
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
        if !matches!(fs::symlink_metadata(&target), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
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
        self.release_stale_lock(session);
        self.start_save_with_media(target, true);
        true
    }

    /// Startup recovery offers for sessions that did not close cleanly.
    fn sessions_window(&mut self, ctx: &egui::Context) {
        if !self.show_sessions || self.pending_sessions.is_empty() {
            return;
        }
        let id = egui::Id::new("recover session");
        let saved = ctx.data(|d| d.get_temp::<(usize, Option<egui::Id>, bool)>(id));
        let (mut index, previous, focus_row) = saved.unwrap_or_else(|| (0, ctx.memory(|m| m.focused()), true));
        let count = self.pending_sessions.len();
        index = index.min(count - 1);
        let now = unix_now();
        let mut action = None;
        let mut close = false;
        let screen = ctx.content_rect().size();
        let width = (screen.x - 60.0).clamp(280.0, 734.0);
        let stacked = width < 610.0;
        let row_height = (screen.y - if stacked { 338.0 } else { 288.0 }).clamp(62.0, 248.0);
        let frame = egui::Frame::new().inner_margin(20).fill(EG_VOID)
            .stroke(Stroke::new(1.0_f32, EG_LINE2)).corner_radius(8);
        let modal = egui::Modal::new(id).frame(frame).backdrop_color(Color32::from_black_alpha(165))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                let heading = |ui: &mut egui::Ui, height, left: &str, right: &str| {
                    let rect = ui.allocate_space(Vec2::new(width, height)).1;
                    ui.painter().text(rect.left_center(), egui::Align2::LEFT_CENTER, left, eg_mono(11.0), EG_ASH);
                    ui.painter().text(rect.right_center(), egui::Align2::RIGHT_CENTER, right, eg_mono(11.0), EG_ASH);
                };
                let title = ui.allocate_space(Vec2::new(width, 46.0)).1;
                ui.painter().text(title.left_top(), egui::Align2::LEFT_TOP, "RECOVER SESSION", eg_display(28.0), EG_BONE);
                ui.painter().hline(title.x_range(), title.bottom(), Stroke::new(1.0_f32, EG_LINE2));
                let x = ui.place(Rect::from_min_size(title.right_top() - Vec2::new(30.0, 0.0), Vec2::splat(30.0)),
                    egui::Button::new(egui::RichText::new("×").color(EG_EMBER)).fill(EG_CARBON))
                    .on_hover_text("close for this run · Esc");
                close = x.clicked();
                let sessions = if count == 1 { "1 SESSION".into() } else { format!("{count} SESSIONS") };
                // At high scale the chosen row can scroll completely out
                // of view. Keep the action target visible while tabbing.
                if count as f32 * 62.0 > row_height {
                    let session = &self.pending_sessions[index];
                    let label = format!("SELECTED {} / {count} · {}", index + 1, session.lock.project);
                    ui.add_sized([width, 28.0],
                        egui::Label::new(egui::RichText::new(label).font(eg_mono(12.0)).color(EG_BONE))
                            .selectable(false).truncate().halign(egui::Align::Min))
                        .on_hover_text(session.lock.path.as_ref().map_or_else(
                            || session.lock.project.clone(), |path| path.display().to_string()));
                } else {
                    heading(ui, 28.0, "PROJECT / AUTOSAVE", &sessions);
                }
                egui::ScrollArea::vertical().id_salt("startup sessions")
                    .max_height(row_height).auto_shrink([false, true]).show(ui, |ui| {
                        for (i, session) in self.pending_sessions.iter().enumerate() {
                            let row = ui.push_id(&session.dir, |ui| session.recovery_row(ui, now, i == index)).inner;
                            if row.clicked() {
                                index = i;
                            }
                            if row.clicked() || i == index && focus_row {
                                row.request_focus();
                            }
                        }
                    });

                let session = &self.pending_sessions[index];
                ui.add_space(10.0);
                let (summary, hint) = session.recovery_detail(now);
                egui::Frame::new().inner_margin(11).stroke(Stroke::new(1.0_f32, EG_LINE)).show(ui, |ui| {
                    ui.set_min_size(Vec2::new(width - 24.0, 44.0));
                    ui.label(egui::RichText::new(summary).font(eg_display(15.0)).color(session.recovery_status().1));
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(hint).font(eg_ui(14.0)).color(EG_BONE));
                });
                heading(ui, 38.0, "DISMISS · THIS RUN ONLY", if session.live { "" } else { "DISCARD · KEEPS AUTOSAVES" });
                let mut key = |ui: &mut egui::Ui, label: &str, size, what| {
                    let primary = what == "recover";
                    let style = if primary { EgKeyStyle::Primary } else { EgKeyStyle::Toggle };
                    let r = ui.push_id((&session.dir, what), |ui| {
                        eg_key(ui, what, Vec2::new(size, 34.0), label, primary, style)
                    }).inner;
                    if r.has_focus() {
                        ui.painter().rect_stroke(r.rect.expand(2.0), 4, Stroke::new(2.0_f32, EG_COBALT), egui::StrokeKind::Outside);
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
                        key(ui, if session.can_save_as() { "RECOVER" } else { "VIEW COPY" }, 92.0, "recover");
                    }
                });
            });
        close |= modal.is_top_modal && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if !close && let Some(what) = action {
            let session = self.pending_sessions[index].clone();
            // Return to the editor after opening a project. A second action
            // must never replace a recovered, unsaved copy. Other sessions
            // keep their locks. Cancel and failed opens leave the row intact.
            let opened = match what {
                "recover" => self.recover_session(&session),
                "save_as" => self.recover_session_and_save_as(&session),
                "read_only" => self.open_session_read_only(&session),
                _ => false,
            };
            if opened || matches!(what, "discard" | "dismiss") {
                if what == "discard" {
                    self.release_stale_lock(&session);
                }
                self.pending_sessions.remove(index);
                close = opened || self.pending_sessions.is_empty();
            }
        }
        if close {
            self.show_sessions = false;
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
    fn template_window(&mut self, ctx: &egui::Context) {
        let Some(mut ui_state) = self.template_ui.clone() else { return };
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
                        ui.add(
                            egui::TextEdit::singleline(&mut ui_state.name).text_color(EG_BONE)
                                .desired_width(260.0)
                                .hint_text("template name"),
                        );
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
                TemplateMode::Save => {
                    match self.save_as_template(&ui_state.name) {
                        Ok(_) => self.template_ui = None,
                        Err(error) => {
                            ui_state.error = Some(error);
                            self.template_ui = Some(ui_state);
                        }
                    }
                }
                TemplateMode::New => {
                    if let Some(index) = ui_state.selected
                        && let Some(template) = ui_state.entries.get(index).cloned()
                    {
                        self.template_ui = None;
                        self.new_project_request(NewProjectTarget::Template(template));
                    } else {
                        self.template_ui = None;
                    }
                }
            }
        } else if !open {
            self.template_ui = None;
        } else {
            self.template_ui = Some(ui_state);
        }
    }

    fn open_template_save(&mut self) {
        self.template_ui = Some(TemplateUi {
            mode: TemplateMode::Save,
            name: format!("{} template", self.project.name),
            entries: Vec::new(),
            selected: None,
            error: None,
        });
    }

    fn open_template_new(&mut self) {
        self.refresh_templates();
        self.template_ui = Some(TemplateUi {
            mode: TemplateMode::New,
            name: String::new(),
            entries: self.templates.clone(),
            selected: None,
            error: None,
        });
    }


    fn collect_all_and_save(&mut self) {
        if self.recorder.is_some() {
            self.error = Some("finish the wav take before collecting project media.".into());
            return;
        }
        if self.save_job.is_some() {
            self.status = "still saving…".into();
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
            return Err("save rusty projects with the .rusty extension.".into());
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
                "destination already contains a project: {}. choose a new project folder.",
                path.display()
            ));
        }
        Ok(())
    }
}

fn project_folder_target(chosen: &Path) -> Result<PathBuf, String> {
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

fn ask_copy_media_into_project() -> bool {
    std::process::Command::new("zenity")
        .args([
            "--question",
            "--title=save rusty project",
            "--text=copy referenced media into this project's media folder?",
            "--ok-label=copy media",
            "--cancel-label=keep external links",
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
            envelopes: Vec::new(),
            session_capture: None,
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
