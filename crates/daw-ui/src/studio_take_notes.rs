// SPDX-License-Identifier: GPL-3.0-or-later
// A note on disk about every audio take that no file of the song holds yet. If
// Rusty ends before one does, the next start finds the take by its note. The
// window only sends small messages; a thread of its own waits for the disk.

use super::*;
use serde::{Deserialize, Serialize};
use std::os::unix::fs::MetadataExt;

/// A note with a higher number is from a newer Rusty and is left alone.
pub(super) const NOTE_VERSION: u32 = 1;

/// Everything the next start needs to put a take in its place.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct TakeNote {
    pub(super) version: u32,
    /// The window that records and its song, as its session lock names them.
    pub(super) owner: SessionLock,
    /// The folder with the autosaves of that session.
    pub(super) folder: PathBuf,
    /// When that song was opened. An older autosave holds another state of it.
    pub(super) opened: u64,
    pub(super) rate: u32,
    pub(super) lanes: Vec<NotedLane>,
    /// Loop recording: the song frames of the loop. Every pass after the first
    /// has a file of its own beside that of the lane.
    pub(super) loop_pass: Option<(u64, u64)>,
    /// A take for a Session slot: the scene, and its length if that is fixed.
    pub(super) slot: Option<(u64, Option<u8>)>,
    /// The map that song frames count on while Rusty follows another clock.
    pub(super) followed: Option<daw_core::TempoMap>,
    /// What a later start made of it.
    pub(super) rescued: Option<Rescued>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct NotedLane {
    pub(super) track: u64,
    /// The name of the finished take. Until then the file is `partial_path`.
    pub(super) path: PathBuf,
    /// Tells the file from another one of that name.
    pub(super) inode: Option<u64>,
    /// Song frame of the first sample that plays, and the samples before it.
    /// None until the input has said when it began.
    pub(super) start: Option<(u64, u64)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Rescued {
    /// The autosave that holds the take, in the folder of its session.
    pub(super) copy: String,
    /// How much came back: samples of the longest lane, and lanes.
    pub(super) frames: u64,
    pub(super) lanes: usize,
}

pub(super) fn write_note(file: &Path, note: &TakeNote) -> Result<(), String> {
    let folder = file.parent().ok_or("a note without a folder")?;
    fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec_pretty(note).map_err(|error| error.to_string())?;
    atomic_save_project(file, &bytes)
}

enum NoteJob {
    Write(PathBuf, Box<TakeNote>),
    /// The take with these lanes ended and is not in the song.
    LeftOut(PathBuf, Vec<PathBuf>),
    Remove(PathBuf),
}

impl NoteJob {
    fn run(self) {
        let (file, result) = match self {
            Self::Write(file, mut note) => {
                for lane in &mut note.lanes {
                    let found = fs::symlink_metadata(partial_path(&lane.path))
                        .or_else(|_| fs::symlink_metadata(&lane.path));
                    lane.inode = found.ok().map(|found| found.ino());
                }
                let result = write_note(&file, &note);
                (file, result)
            }
            // What was recorded stays named. An empty or cancelled take left
            // no sound that a later start could offer.
            Self::LeftOut(_, lanes)
                if lanes
                    .iter()
                    .any(|path| path.exists() || partial_path(path).exists()) =>
            {
                return;
            }
            Self::LeftOut(file, _) | Self::Remove(file) => {
                let result = match fs::remove_file(&file) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                        Err(error.to_string())
                    }
                    _ => Ok(()),
                };
                (file, result)
            }
        };
        if let Err(error) = result {
            eprintln!("Rusty could not update {}: {error}", file.display());
        }
    }
}

struct NoteWorker {
    jobs: mpsc::Sender<NoteJob>,
    /// Closes when the thread has done all of them.
    ended: mpsc::Receiver<()>,
}

impl NoteWorker {
    fn start() -> Self {
        let (jobs, inbox) = mpsc::channel::<NoteJob>();
        let (end, ended) = mpsc::channel();
        std::thread::spawn(move || {
            let _end: mpsc::Sender<()> = end;
            while let Ok(first) = inbox.recv() {
                let mut waiting: Vec<_> = std::iter::once(first).chain(inbox.try_iter()).collect();
                while !waiting.is_empty() {
                    let job = waiting.remove(0);
                    // Only the newest state of a note is worth a wait.
                    let outdated = matches!(&job, NoteJob::Write(file, _) if waiting.iter().any(
                        |later| matches!(later, NoteJob::Write(next, _) | NoteJob::Remove(next) if next == file)
                    ));
                    if !outdated {
                        job.run();
                    }
                }
            }
        });
        Self { jobs, ended }
    }
}

/// The take that runs, as its note has it.
struct RunningNote {
    file: PathBuf,
    lanes: Vec<PathBuf>,
    /// The note says where the take begins.
    placed: bool,
}

/// Which takes have a note, and what has to happen before each one goes.
#[derive(Default)]
pub(super) struct TakeNotes {
    worker: Option<NoteWorker>,
    running: Option<RunningNote>,
    /// Takes that are in the song and in no file that is known to be written.
    in_song: Vec<PathBuf>,
    /// Those of them that the running autosave or save holds.
    in_autosave: Vec<PathBuf>,
    in_save: Vec<PathBuf>,
}

impl TakeNotes {
    fn send(&mut self, job: NoteJob) {
        let worker = self.worker.get_or_insert_with(NoteWorker::start);
        let _ = worker.jobs.send(job);
    }

    /// The offer of this take is settled. Its sound files stay.
    pub(super) fn remove(&mut self, note: PathBuf) {
        self.send(NoteJob::Remove(note));
    }

    /// The notes a file will settle that is written from the song of now.
    pub(super) fn in_song(&self) -> Vec<PathBuf> {
        self.in_song.clone()
    }

    fn settle(&mut self, files: Vec<PathBuf>) {
        for file in files {
            self.in_song.retain(|other| *other != file);
            self.send(NoteJob::Remove(file));
        }
    }

    pub(super) fn autosave_begins(&mut self) {
        self.in_autosave = self.in_song();
    }

    /// The autosave ended. What a written one holds needs no note.
    pub(super) fn autosave_ended(&mut self, written: bool) {
        let files = std::mem::take(&mut self.in_autosave);
        if written {
            self.settle(files);
        }
    }

    pub(super) fn save_begins(&mut self, files: Vec<PathBuf>) {
        self.in_save = files;
    }

    pub(super) fn save_ended(&mut self, written: bool) {
        let files = std::mem::take(&mut self.in_save);
        if written {
            self.settle(files);
        }
    }

    /// The user gave up what the song holds. Its sound files stay.
    pub(super) fn forget_song(&mut self) {
        self.running = None;
        self.in_autosave.clear();
        self.in_save.clear();
        let files = std::mem::take(&mut self.in_song);
        self.settle(files);
    }

    /// Before the program ends: let the thread finish. What it can not do in
    /// time the next start sorts out.
    pub(super) fn finish(&mut self, limit: Duration) {
        if let Some(NoteWorker { jobs, ended }) = self.worker.take() {
            drop(jobs);
            let _ = ended.recv_timeout(limit);
        }
    }
}

impl ActiveRecording {
    /// Whether `start` is more than an estimate.
    fn start_is_known(&self) -> bool {
        #[cfg(feature = "native-pipewire")]
        if let Some(native) = &self.native {
            return native.first_frame().is_some();
        }
        match &self.tap {
            Some(tap) => tap.first_frame().is_some(),
            None => {
                self.timing.is_some()
                    || self.clock.first_capture.load(Ordering::Acquire) != u64::MAX
            }
        }
    }

    fn noted_lanes(&self, placed: bool) -> Vec<NotedLane> {
        let lane = |track, path: &PathBuf, start: TakeStart| NotedLane {
            track,
            path: path.clone(),
            inode: None,
            start: placed.then_some((start.frame, start.trim)),
        };
        let others = self.preview.control.lock().unwrap();
        std::iter::once(lane(self.track_id, &self.path, self.start()))
            .chain(others.secondary.iter().map(|other| {
                let start = self.start_of(
                    other.calibration,
                    other.arm_frame,
                    other.output_delay_frames,
                );
                lane(other.track_id, &other.path, start)
            }))
            .collect()
    }
}

impl Studio {
    /// Called in every frame of a take. Writes its note when it begins, and
    /// again when the input has said where it belongs.
    pub(super) fn note_running_take(&mut self) {
        self.settle_take_note();
        let Some(take) = &self.recorder else {
            return;
        };
        let placed = take.start_is_known();
        let first =
            !matches!(&self.recovery.takes.running, Some(note) if note.lanes[0] == take.path);
        if !first && (!placed || matches!(&self.recovery.takes.running, Some(note) if note.placed))
        {
            return;
        }
        let Some(folder) = self.recovery.takes_folder() else {
            return;
        };
        let held = self
            .project_path
            .as_deref()
            .filter(|_| self.read_only.is_none());
        let Some(owner) = SessionLock::of_this_window(&self.project.name, held) else {
            return;
        };
        let lanes = take.noted_lanes(placed);
        let name = take.path.file_stem().unwrap_or_default();
        let running = RunningNote {
            file: folder.join(name).with_extension("json"),
            lanes: lanes.iter().map(|lane| lane.path.clone()).collect(),
            placed,
        };
        let note = TakeNote {
            version: NOTE_VERSION,
            owner,
            folder: self.autosave_dir(),
            opened: self.recovery.opened(),
            rate: take.clock.sample_rate,
            lanes,
            loop_pass: take.timing.and_then(|plan| plan.loop_pass),
            slot: self
                .session_record_target
                .map(|slot| (slot.scene, slot.bars)),
            followed: self.external_clock.applied.clone(),
            rescued: None,
        };
        let job = NoteJob::Write(running.file.clone(), Box::new(note));
        self.recovery.takes.send(job);
        self.recovery.takes.running = Some(running);
        if first {
            self.want_autosave_for_take();
        }
    }

    /// The next start puts a take into an autosave. So while one runs, there is
    /// one of the song as it is without it, also when the song is saved.
    pub(super) fn want_autosave_for_take(&mut self) {
        let dir = self.autosave_dir();
        self.recovery
            .want_autosave_for_take(&dir, self.history.revision());
    }

    /// Once the take has left the recorder: in the song it keeps its note until a file
    /// holds it. Otherwise the note stays as long as there is sound. Called
    /// before anything writes the song, so that it knows what it holds.
    pub(super) fn settle_take_note(&mut self) {
        let running = |note: &mut RunningNote| {
            !self
                .recorder
                .as_ref()
                .is_some_and(|take| take.path == note.lanes[0])
        };
        let Some(note) = self.recovery.takes.running.take_if(running) else {
            return;
        };
        let used = crate::project_media::referenced_paths(&self.project);
        if note.lanes.iter().all(|path| used.contains(path)) {
            self.recovery.takes.in_song.push(note.file);
        } else {
            let job = NoteJob::LeftOut(note.file, note.lanes);
            self.recovery.takes.send(job);
        }
    }
}

#[cfg(test)]
#[path = "studio_take_notes_tests.rs"]
pub(super) mod take_notes_tests;
