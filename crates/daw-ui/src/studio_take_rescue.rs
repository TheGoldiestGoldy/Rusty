// SPDX-License-Identifier: GPL-3.0-or-later
// The next start after a take was cut off. Each note of a dead window is put
// into the newest autosave of its session, and the result is written as one
// more autosave beside it, which the recovery window offers like any other.
// A sound file is repaired and renamed only after every check has matched.

use super::*;
use std::os::unix::fs::MetadataExt;

/// What the next start made of one note.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TakeReport {
    pub(super) note: PathBuf,
    pub(super) found: TakeFound,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum TakeFound {
    /// The newest autosave holds it: samples of the longest lane, and lanes.
    Back {
        frames: u64,
        rate: u32,
        lanes: usize,
    },
    /// Nothing was placed or changed. Why, and where the sound is.
    Left { why: String, files: Vec<PathBuf> },
}

/// A lane whose sound passed every check.
struct Found<'a> {
    lane: &'a NotedLane,
    /// The finished name is not given yet.
    unfinished: bool,
    channels: u16,
    frames: u64,
    start: (u64, u64),
}

/// The notes of windows that have ended, the oldest sound first.
fn dead_notes(takes: &Path) -> Vec<(PathBuf, TakeNote)> {
    let mut notes: Vec<_> = fs::read_dir(takes)
        .into_iter()
        .flatten()
        .flatten()
        .map(|item| item.path())
        .filter(|path| path.extension().is_some_and(|kind| kind == "json"))
        .filter_map(|path| {
            // A note that does not read stays on disk as it is.
            let note: TakeNote = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
            (note.version <= NOTE_VERSION && !lock_is_live(&note.owner)).then_some((path, note))
        })
        .collect();
    notes.sort_by_cached_key(|(path, note)| (last_sound(&note.lanes), path.clone()));
    notes
}

/// When the last sample reached a file of these lanes, in seconds.
fn last_sound(lanes: &[NotedLane]) -> u64 {
    lanes
        .iter()
        .filter_map(|lane| {
            fs::metadata(partial_path(&lane.path))
                .or_else(|_| fs::metadata(&lane.path))
                .ok()
        })
        .map(|file| u64::try_from(file.mtime()).unwrap_or(0))
        .max()
        .unwrap_or(0)
}

fn is_lock_of(lock: &SessionLock, owner: &SessionLock) -> bool {
    (lock.pid, lock.start_time, &lock.boot) == (owner.pid, owner.start_time, &owner.boot)
}

/// The folder whose lock the window of `note` still holds.
fn locked_folder(root: &Path, note: &TakeNote) -> Option<PathBuf> {
    fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|item| item.path())
        .find(|dir| read_session_lock(dir).is_some_and(|lock| is_lock_of(&lock, &note.owner)))
}

/// A window that closed cleanly released its lock, also when a take of it was
/// not in the song. That take is offered too, so its session gets a lock again.
/// Returns the folders that got one.
pub(super) fn restore_session_locks(root: &Path, takes: &Path) -> Vec<PathBuf> {
    let mut restored = Vec::new();
    for (_, note) in dead_notes(takes) {
        if locked_folder(root, &note).is_some() || read_session_lock(&note.folder).is_some() {
            continue;
        }
        let written = fs::create_dir_all(&note.folder)
            .map_err(|error| error.to_string())
            .and_then(|()| {
                let lock = note.owner.to_json().to_string();
                atomic_save_project(&note.folder.join("session.lock"), lock.as_bytes())
            });
        match written {
            Ok(()) => restored.push(note.folder),
            Err(error) => eprintln!("Rusty could not offer a take again: {error}"),
        }
    }
    restored
}

/// Put every cut-off take in its autosave and list the sessions to offer. One
/// window at a time: the file lock goes by itself if Rusty dies. `restored`
/// are the folders that got a lock again only to offer a take.
pub(super) fn look_for_sessions(
    root: &Path,
    takes: &Path,
    mut restored: Vec<PathBuf>,
) -> Vec<StaleSession> {
    let turn = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(takes.join(".lock"))
        .and_then(|file| file.lock().map(|()| file));
    // Without the turn two windows could place one take twice.
    let mut reports = Vec::new();
    if turn.is_ok() {
        restored.extend(restore_session_locks(root, takes));
        for (file, note) in dead_notes(takes) {
            let owned = locked_folder(root, &note);
            let folder = owned.clone().unwrap_or_else(|| note.folder.clone());
            if let Some(found) = rescue(&file, note, &folder, owned.is_some()) {
                reports.push((folder, TakeReport { note: file, found }));
            }
        }
        // Such a lock has no other reason to be there.
        for folder in restored {
            if !reports.iter().any(|(offered, _)| *offered == folder)
                && read_session_lock(&folder).is_some_and(|lock| !lock_is_live(&lock))
            {
                let _ = fs::remove_file(folder.join("session.lock"));
            }
        }
    }
    scan_sessions_with(root, reports)
}

fn load_song(file: &Path) -> Option<daw_core::LoadedProject> {
    load_project_bytes(&fs::read(file).ok()?).ok()
}

/// The sounds that the song's own file names. A collected save has a copy of a
/// take in the song's folder.
fn in_saved_song(note: &TakeNote) -> Vec<PathBuf> {
    let Some(file) = &note.owner.path else {
        return Vec::new();
    };
    let Some(mut song) = load_song(file) else {
        return Vec::new();
    };
    if crate::project_media::resolve_opened_paths(&mut song.project, file).is_err() {
        return Vec::new();
    }
    crate::project_media::referenced_paths(&song.project)
}

fn holds(used: &[PathBuf], song_file: Option<&Path>, lane: &NotedLane) -> bool {
    let folder = song_file.and_then(Path::parent);
    used.iter().any(|path| {
        path == &lane.path
            || lane.inode.is_some() && fs::metadata(path).ok().map(|file| file.ino()) == lane.inode
            || folder.is_some_and(|folder| path.starts_with(folder))
                && path.file_name() == lane.path.file_name()
    })
}

/// Every file a take left, for a sentence that names them. The finished name
/// stands for a lane without one.
fn files_of(note: &TakeNote) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for lane in &note.lanes {
        let mut found: Vec<_> = [lane.path.clone(), partial_path(&lane.path)]
            .into_iter()
            .filter(|path| path.exists())
            .collect();
        if note.loop_pass.is_some()
            && let (Some(folder), Some(stem)) = (lane.path.parent(), lane.path.file_stem())
        {
            let pass = format!("{}-pass", stem.to_string_lossy());
            found.extend(
                fs::read_dir(folder)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|item| item.file_name().to_string_lossy().starts_with(&pass))
                    .map(|item| item.path()),
            );
        }
        if found.is_empty() {
            found.push(lane.path.clone());
        }
        files.append(&mut found);
    }
    files
}

/// Whether no lane has a single sample on disk, though each has its file.
fn nothing_was_recorded(lanes: &[NotedLane]) -> bool {
    lanes.iter().all(|lane| {
        fs::metadata(partial_path(&lane.path))
            .or_else(|_| fs::metadata(&lane.path))
            .is_ok_and(|file| file.len() <= WAV_HEADER_BYTES)
    })
}

fn check<'a>(note: &TakeNote, lane: &'a NotedLane) -> Result<Found<'a>, &'static str> {
    let partial = partial_path(&lane.path);
    let unfinished = match (partial.exists(), lane.path.exists()) {
        (true, true) => return Err("there is an unfinished and a finished file of it."),
        (false, false) => return Err("its sound file is gone."),
        (unfinished, _) => unfinished,
    };
    let file = if unfinished { &partial } else { &lane.path };
    let meta = fs::symlink_metadata(file).map_err(|_| "its sound file cannot be read.")?;
    if !meta.is_file() || lane.inode != Some(meta.ino()) {
        return Err("another file has the name of its sound file.");
    }
    let reader = hound::WavReader::open(file).map_err(|_| "its sound file cannot be read.")?;
    let spec = reader.spec();
    if spec.sample_rate != note.rate
        || !(1..=2).contains(&spec.channels)
        || spec.bits_per_sample != 32
        || spec.sample_format != hound::SampleFormat::Float
    {
        return Err("its sound file is not as rusty wrote it.");
    }
    // The header of an unfinished file is up to a second behind its length.
    let frames = if unfinished {
        meta.len().saturating_sub(WAV_HEADER_BYTES) / (u64::from(spec.channels) * 4)
    } else {
        u64::from(reader.duration())
    };
    let start = lane
        .start
        .ok_or("rusty had not yet noted where it begins.")?;
    if start.1 >= frames {
        return Err("it ends before the song begins.");
    }
    Ok(Found {
        lane,
        unfinished,
        channels: spec.channels,
        frames,
        start,
    })
}

/// Give a take its finished name, with a header that counts what is there, and
/// make sure it is on the disk before a song names it.
fn finish_file(found: &Found) -> Result<(), String> {
    let partial = partial_path(&found.lane.path);
    let file = if found.unfinished {
        &partial
    } else {
        &found.lane.path
    };
    let describe = |error: std::io::Error| format!("{}: {error}", file.display());
    let open = fs::OpenOptions::new()
        .read(true)
        .write(found.unfinished)
        .open(file)
        .map_err(describe)?;
    if found.unfinished {
        repair_interrupted_wav(&open, found.channels).map_err(describe)?;
    }
    open.sync_all().map_err(describe)?;
    if found.unfinished {
        publish_take(&partial, &found.lane.path, rename_take_noreplace).map_err(describe)?;
    }
    if let Some(folder) = found.lane.path.parent() {
        crate::project_media::sync_directory(folder)?;
    }
    Ok(())
}

/// None when there is nothing to tell about this note.
fn rescue(file: &Path, mut note: TakeNote, folder: &Path, owned: bool) -> Option<TakeFound> {
    let entries = list_autosaves(folder);
    if let Some(done) = &note.rescued
        && entries
            .iter()
            .any(|entry| entry.preview.is_some() && entry.path == folder.join(&done.copy))
    {
        return Some(TakeFound::Back {
            frames: done.frames,
            rate: note.rate,
            lanes: done.lanes,
        });
    }
    // An older autosave holds the song of another time.
    let base = entries
        .iter()
        .find(|entry| owned && entry.preview.is_some() && entry.written >= note.opened);
    let song = base.and_then(|entry| load_song(&entry.path));
    let mut used = song.as_ref().map_or_else(Vec::new, |song| {
        crate::project_media::referenced_paths(&song.project)
    });
    used.extend(in_saved_song(&note));
    let missing: Vec<_> = note
        .lanes
        .iter()
        .filter(|lane| !holds(&used, note.owner.path.as_deref(), lane))
        .cloned()
        .collect();
    if missing.is_empty() || nothing_was_recorded(&missing) {
        // The sound files stay, whatever they hold.
        let _ = fs::remove_file(file);
        return None;
    }
    let left = |note: &TakeNote, why: String| {
        Some(TakeFound::Left {
            why,
            files: files_of(note),
        })
    };
    if note.loop_pass.is_some() {
        return left(&note, "a loop recording is not put back yet.".into());
    }
    if note.slot.is_some() {
        return left(
            &note,
            "a take for a session slot is not put back yet.".into(),
        );
    }
    let Some(song) = song else {
        return left(&note, "no autosave of that song can be opened.".into());
    };
    if song.read_only.is_some() {
        return left(&note, "the song is from a newer rusty.".into());
    }
    let mut project = song.project;
    let found: Result<Vec<_>, _> = missing.iter().map(|lane| check(&note, lane)).collect();
    let found = match found {
        Ok(found) => found,
        Err(why) => return left(&note, why.into()),
    };
    for lane in &found {
        let track = project.tracks.iter().find(|t| t.id == lane.lane.track);
        if !track.is_some_and(|t| t.kind == TrackKind::Audio && t.frozen.is_none()) {
            return left(&note, "its track is gone or frozen.".into());
        }
    }
    let clips: usize = project.tracks.iter().map(|t| t.clips.len()).sum();
    if clips + found.len() > MAX_CLIPS {
        return left(&note, "the song has no room for another clip.".into());
    }

    // The copy is as new as the last sound, and newer than every autosave
    // there: the newest one that loads is offered.
    let noted = note.rescued.as_ref().map(|done| done.copy.clone());
    let name = noted
        .filter(|name| !folder.join(name).exists())
        .unwrap_or_else(|| {
            let newest = entries.first().map_or(0, |entry| entry.written);
            let mut stamp = last_sound(&missing).max(newest.saturating_add(1));
            while folder.join(format!("autosave-{stamp}.rusty")).exists() {
                stamp += 1;
            }
            format!("autosave-{stamp}.rusty")
        });
    let frames = found.iter().map(|lane| lane.frames).max().unwrap_or(0);
    let lanes = found.len();
    note.rescued = Some(Rescued {
        copy: name.clone(),
        frames,
        lanes,
    });
    // Before anything changes: a start after a kill goes on from here.
    let written = write_note(file, &note).and_then(|()| -> Result<(), String> {
        let map = note.followed.as_ref().unwrap_or(&project.tempo_map).clone();
        let mut id = project.next_object_id().ok_or("the song has no free id")?;
        for lane in &found {
            finish_file(lane)?;
            let path = lane.lane.path.clone();
            let clip = take_clip(&map, id, path, lane.start, lane.frames, note.rate);
            id = id.saturating_add(1);
            if let Some(track) = project.track_mut(lane.lane.track) {
                track.clips.push(clip);
            }
        }
        let bytes = ProjectSnapshot::new(&project).to_json(false)?;
        atomic_save_project(&folder.join(&name), &bytes)
    });
    match written {
        Ok(()) => Some(TakeFound::Back {
            frames,
            rate: note.rate,
            lanes,
        }),
        Err(error) => left(&note, format!("it could not be written: {error}")),
    }
}

/// "12 s" or "4 min 12 s", a started second counted as one.
pub(super) fn length_words(frames: u64, rate: u32) -> String {
    let seconds = frames.div_ceil(u64::from(rate.max(1)));
    match seconds / 60 {
        0 => format!("{seconds} s"),
        minutes => format!("{minutes} min {} s", seconds % 60),
    }
}

impl StaleSession {
    /// What the row says about `summary` and `hint`, which tell of the copy,
    /// once the cut-off takes are counted in.
    pub(super) fn with_takes(&self, summary: String, hint: &'static str) -> (String, &'static str) {
        let readable = !self.live
            && self
                .newest
                .as_ref()
                .and_then(|copy| copy.preview.as_ref())
                .is_some_and(|preview| !preview.read_only);
        let mut back = Vec::new();
        let mut left = Vec::new();
        for take in &self.takes {
            match &take.found {
                TakeFound::Back {
                    frames,
                    rate,
                    lanes,
                } => back.push((length_words(*frames, *rate), *lanes)),
                TakeFound::Left { why, files } => {
                    let first = files.first().map(|file| file.display().to_string());
                    let more = match files.len() {
                        0 | 1 => String::new(),
                        count => format!(" and {} more beside it", count - 1),
                    };
                    left.push(format!(
                        "a recording was cut off and could not be put in the song. {why}\n{}{more}",
                        first.unwrap_or_default()
                    ));
                }
            }
        }
        let back = match back.as_slice() {
            [] => None,
            [(length, 1)] => Some(format!(
                "your song with the recording that was cut off: {length} on 1 track."
            )),
            [(length, lanes)] => Some(format!(
                "your song with the recording that was cut off: {length} on {lanes} tracks."
            )),
            more => Some(format!(
                "your song with {} recordings that were cut off.",
                more.len()
            )),
        };
        match (back, left.is_empty()) {
            (Some(back), none_left) if readable => (
                std::iter::once(back)
                    .chain((!none_left).then(|| left.join("\n")))
                    .collect::<Vec<_>>()
                    .join("\n"),
                "recover opens it as an unsaved copy. the song's own file stays as it is.",
            ),
            (_, false) if readable => (
                left.join("\n"),
                "recover opens the song without it. the sound file stays where it is.",
            ),
            (_, false) => (
                left.join("\n"),
                "its sound stays on disk. discard ends this entry. no file is deleted.",
            ),
            _ if self.song_newer => (
                format!("{summary}\nthe song's file is newer than this copy."),
                hint,
            ),
            _ => (summary, hint),
        }
    }
}

#[cfg(test)]
#[path = "studio_take_rescue_tests.rs"]
mod take_rescue_tests;
