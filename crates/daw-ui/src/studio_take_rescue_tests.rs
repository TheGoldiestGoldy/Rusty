// SPDX-License-Identifier: GPL-3.0-or-later
// The next start after a take was cut off. A kill is built by hand: the note,
// the autosave and the sound file are left as a dead Rusty would leave them,
// and the session is given to a process that cannot exist.

use super::*;
use crate::studio::studio_take_notes::take_notes_tests::{ARMED_AT, RATE, Rig, rig};
use std::os::unix::fs::MetadataExt;

/// A take that was cut off, and the clips a normal Stop had made of it.
struct CutOff {
    rig: Rig,
    stopped: Vec<Clip>,
    folder: PathBuf,
}

/// Record, write the note and the autosave of a running take, then press Stop
/// to learn where the take belongs. Stop leaves note and autosave as they
/// were, so what is left is a Rusty that died before it wrote the song.
fn cut_off(tag: &str) -> CutOff {
    let mut rig = rig(tag);
    rig.record();
    rig.studio.note_running_take();
    rig.autosave();
    rig.studio.write_own_lock();
    let notes = rig.notes();
    assert_eq!(notes.len(), 1);
    rig.studio.finish_recording();
    assert!(rig.studio.error.is_none(), "{:?}", rig.studio.error);
    let stopped: Vec<_> = rig
        .studio
        .project
        .tracks
        .iter()
        .flat_map(|track| track.clips.iter().cloned())
        .collect();
    assert_eq!(stopped.len(), 2);
    let folder = rig.studio.autosave_dir();
    let cut = CutOff {
        rig,
        stopped,
        folder,
    };
    cut.kill();
    cut
}

impl CutOff {
    fn takes(&self) -> PathBuf {
        self.rig.take.dir.join("state/takes")
    }

    fn note_files(&self) -> Vec<PathBuf> {
        fs::read_dir(self.takes())
            .into_iter()
            .flatten()
            .flatten()
            .map(|item| item.path())
            .filter(|path| path.extension().is_some_and(|kind| kind == "json"))
            .collect()
    }

    fn note(&self) -> TakeNote {
        serde_json::from_slice(&fs::read(&self.note_files()[0]).unwrap()).unwrap()
    }

    fn change_note(&self, change: impl FnOnce(&mut TakeNote)) {
        let mut note = self.note();
        change(&mut note);
        write_note(&self.note_files()[0], &note).unwrap();
    }

    /// Give note and lock to a process that cannot exist.
    fn kill(&self) {
        self.change_note(|note| note.owner.pid = u32::MAX);
        let mut lock = read_session_lock(&self.folder).unwrap();
        lock.pid = u32::MAX;
        fs::write(self.folder.join("session.lock"), lock.to_json().to_string()).unwrap();
    }

    /// The next start.
    fn start(&self) -> Vec<StaleSession> {
        look_for_sessions(
            &self.rig.studio.recovery.autosaves_root(),
            &self.takes(),
            Vec::new(),
        )
    }

    fn autosaves(&self) -> Vec<AutosaveEntry> {
        list_autosaves(&self.folder)
    }

    /// The take as the file was while it was written: its working name, and a
    /// header that counts no sound yet.
    fn unfinish(&self) {
        for path in &self.rig.paths {
            let partial = partial_path(path);
            fs::rename(path, &partial).unwrap();
            let mut bytes = fs::read(&partial).unwrap();
            bytes[4..8].copy_from_slice(&60_u32.to_le_bytes());
            bytes[64..68].copy_from_slice(&0_u32.to_le_bytes());
            fs::write(&partial, bytes).unwrap();
        }
    }
}

fn clips_in(file: &Path) -> Vec<Clip> {
    load_project_bytes(&fs::read(file).unwrap())
        .unwrap()
        .project
        .tracks
        .iter()
        .flat_map(|track| track.clips.iter().cloned())
        .collect()
}

/// Same place, same length, same sound. The clip's own number may differ.
fn assert_as_stopped(found: &[Clip], stopped: &[Clip]) {
    assert_eq!(found.len(), stopped.len(), "{found:?}");
    for (found, stopped) in found.iter().zip(stopped) {
        let mut found = found.clone();
        found.id = stopped.id;
        assert_eq!(&found, stopped);
    }
}

#[test]
fn a_cut_off_take_is_offered_once_in_its_place() {
    let cut = cut_off("rescue-once");
    let sound: Vec<_> = cut.rig.paths.iter().map(|p| fs::read(p).unwrap()).collect();
    cut.unfinish();
    let sessions = cut.start();
    let [session] = sessions.as_slice() else {
        panic!("one session: {sessions:?}")
    };
    let [take] = session.takes.as_slice() else {
        panic!("one take: {:?}", session.takes)
    };
    assert_eq!(
        take.found,
        TakeFound::Back {
            frames: u64::from(RATE) / 2,
            rate: RATE,
            lanes: 2
        }
    );
    let newest = session.newest.as_ref().unwrap();
    assert_as_stopped(&clips_in(&newest.path), &cut.stopped);
    let ClipKind::Audio(audio) = &cut.stopped[0].kind else {
        panic!("audio")
    };
    assert_eq!(audio.source_offset_frames, 0);
    assert_eq!(
        cut.stopped[0].start.ticks(),
        tick_at_project_frame(&cut.rig.studio.project.tempo_map, RATE, ARMED_AT)
    );
    // Every sample is there, under the finished name.
    for (path, sound) in cut.rig.paths.iter().zip(&sound) {
        assert_eq!(&fs::read(path).unwrap(), sound);
        assert!(!partial_path(path).exists());
    }

    // The start after that offers the same copy and makes no other.
    let count = cut.autosaves().len();
    let again = cut.start();
    assert_eq!(cut.autosaves().len(), count);
    assert_eq!(again[0].takes, session.takes);
    assert_as_stopped(
        &clips_in(&again[0].newest.as_ref().unwrap().path),
        &cut.stopped,
    );
}

/// A kill between any two steps of the rescue.
#[test]
fn a_copy_that_was_made_is_not_made_again() {
    let cut = cut_off("rescue-killed");
    cut.unfinish();
    let partials: Vec<_> = cut
        .rig
        .paths
        .iter()
        .map(|path| fs::read(partial_path(path)).unwrap())
        .collect();
    let before = cut.autosaves().len();
    let session = cut.start().remove(0);
    let copy = session.newest.unwrap().path;
    let finished: Vec<_> = cut.rig.paths.iter().map(|p| fs::read(p).unwrap()).collect();

    // Killed after the note named the copy; after the header was repaired;
    // and after the sound got its finished name.
    for step in ["note", "header", "name"] {
        fs::remove_file(&copy).unwrap();
        for (index, path) in cut.rig.paths.iter().enumerate() {
            match step {
                "note" => {
                    fs::write(partial_path(path), &partials[index]).unwrap();
                    fs::remove_file(path).unwrap();
                }
                "header" => fs::rename(path, partial_path(path)).unwrap(),
                _ => {}
            }
        }
        // A file that was written anew is another file to the note.
        cut.change_note(|note| {
            for lane in &mut note.lanes {
                let file =
                    fs::metadata(partial_path(&lane.path)).or_else(|_| fs::metadata(&lane.path));
                lane.inode = Some(file.unwrap().ino());
            }
        });
        let session = cut.start().remove(0);
        assert_eq!(session.newest.unwrap().path, copy, "{step}");
        assert_eq!(cut.autosaves().len(), before + 1, "{step}");
        assert_as_stopped(&clips_in(&copy), &cut.stopped);
        for (path, finished) in cut.rig.paths.iter().zip(&finished) {
            assert_eq!(&fs::read(path).unwrap(), finished, "{step}");
        }
    }
}

#[test]
fn a_take_that_is_in_the_song_is_not_offered() {
    // The autosave after Stop was written, the note not yet removed.
    let mut cut = cut_off("rescue-autosaved");
    cut.rig
        .studio
        .recovery
        .takes
        .finish(Duration::from_secs(10));
    let dir = cut.folder.clone();
    let lock = fs::read(dir.join("session.lock")).unwrap();
    let bytes = ProjectSnapshot::new(&cut.rig.studio.project)
        .to_json(false)
        .unwrap();
    write_autosave(&dir, &bytes, unix_now() + 5, 5).unwrap();
    fs::write(dir.join("session.lock"), lock).unwrap();
    let count = cut.autosaves().len();
    let sessions = cut.start();
    assert!(sessions[0].takes.is_empty(), "{sessions:?}");
    assert_eq!(cut.autosaves().len(), count);
    assert!(cut.note_files().is_empty());

    // The song's own file was written, the autosave not.
    let cut = cut_off("rescue-saved");
    let song = cut.rig.take.dir.join("Song.rusty");
    let bytes = ProjectSnapshot::new(&cut.rig.studio.project)
        .to_json(true)
        .unwrap();
    fs::write(&song, bytes).unwrap();
    cut.change_note(|note| note.owner.path = Some(song.clone()));
    let count = cut.autosaves().len();
    let sessions = cut.start();
    assert!(sessions[0].takes.is_empty(), "{sessions:?}");
    assert_eq!(cut.autosaves().len(), count);
    assert!(cut.note_files().is_empty());
}

#[test]
fn a_take_of_another_open_window_is_not_offered() {
    let cut = cut_off("rescue-live");
    cut.unfinish();
    cut.change_note(|note| {
        note.owner = SessionLock::of_this_window("Song", None).unwrap();
    });
    let note = fs::read(&cut.note_files()[0]).unwrap();
    let count = cut.autosaves().len();
    let sessions = cut.start();
    assert!(sessions.iter().all(|session| session.takes.is_empty()));
    assert_eq!(cut.autosaves().len(), count);
    assert_eq!(fs::read(&cut.note_files()[0]).unwrap(), note);
    assert!(cut.rig.paths.iter().all(|p| partial_path(p).exists()));
}

#[test]
fn a_take_that_does_not_match_is_named_and_left_alone() {
    for case in ["other file", "two files", "gone", "loop", "not begun"] {
        let cut = cut_off(&format!("rescue-odd-{}", case.replace(' ', "-")));
        cut.unfinish();
        let lead = &cut.rig.paths[1];
        let partial = partial_path(lead);
        match case {
            "other file" => {
                let other = partial.with_extension("other");
                fs::copy(&partial, &other).unwrap();
                fs::rename(&other, &partial).unwrap();
            }
            "two files" => {
                fs::copy(&partial, lead).unwrap();
            }
            "gone" => fs::remove_file(&partial).unwrap(),
            "loop" => cut.change_note(|note| note.loop_pass = Some((0, 48_000))),
            _ => cut.change_note(|note| note.lanes[1].start = None),
        }
        let files = |cut: &CutOff| {
            cut.rig
                .paths
                .iter()
                .flat_map(|path| [fs::read(path).ok(), fs::read(partial_path(path)).ok()])
                .collect::<Vec<_>>()
        };
        let before = files(&cut);
        let count = cut.autosaves().len();
        let sessions = cut.start();
        let [take] = sessions[0].takes.as_slice() else {
            panic!("{case}: {sessions:?}")
        };
        let TakeFound::Left { why, files: named } = &take.found else {
            panic!("{case}: {take:?}")
        };
        assert!(!why.is_empty(), "{case}");
        // The whole path of the sound, so that he can import it.
        assert!(
            named.iter().any(|file| file.starts_with(&cut.rig.take.dir)),
            "{case}: {named:?}"
        );
        assert_eq!(files(&cut), before, "{case}");
        assert_eq!(cut.autosaves().len(), count, "{case}");
        assert_eq!(cut.note_files().len(), 1, "{case}");
    }
}

#[test]
fn a_track_that_is_gone_leaves_the_take_unplaced() {
    let cut = cut_off("rescue-no-track");
    cut.unfinish();
    for entry in cut.autosaves() {
        let mut project = load_project_bytes(&fs::read(&entry.path).unwrap())
            .unwrap()
            .project;
        project.tracks.truncate(1);
        let bytes = ProjectSnapshot::new(&project).to_json(false).unwrap();
        fs::write(&entry.path, bytes).unwrap();
    }
    let sessions = cut.start();
    assert!(matches!(sessions[0].takes[0].found, TakeFound::Left { .. }));
    assert!(cut.rig.paths.iter().all(|p| partial_path(p).exists()));
}

#[test]
fn the_row_says_how_much_came_back() {
    let cut = cut_off("rescue-words");
    cut.unfinish();
    let session = cut.start().remove(0);
    assert_eq!(
        session.recovery_detail(unix_now()),
        (
            "your song with the recording that was cut off: 1 s on 2 tracks.".to_owned(),
            "recover opens it as an unsaved copy. the song's own file stays as it is."
        )
    );
    assert_eq!(length_words(252 * 48_000, 48_000), "4 min 12 s");
    assert_eq!(length_words(60 * 48_000, 48_000), "1 min 0 s");
    assert_eq!(length_words(1, 48_000), "1 s");
}

#[test]
fn a_take_that_was_left_out_is_named_with_its_reason_and_path() {
    let cut = cut_off("rescue-named");
    cut.unfinish();
    fs::remove_file(partial_path(&cut.rig.paths[0])).unwrap();
    let session = cut.start().remove(0);
    let (summary, hint) = session.recovery_detail(unix_now());
    assert!(
        summary.starts_with("a recording was cut off and could not be put in the song."),
        "{summary}"
    );
    assert!(summary.contains("its sound file is gone."), "{summary}");
    assert!(
        summary.contains(&cut.rig.paths[0].display().to_string()),
        "{summary}"
    );
    assert!(hint.contains("without it"), "{hint}");
}

#[test]
fn an_older_copy_than_the_saved_song_says_so() {
    let mut rig = rig("rescue-newer-song");
    let copy = rig.autosave();
    let song = rig.take.dir.join("Song.rusty");
    fs::write(&song, fs::read(&copy).unwrap()).unwrap();
    let earlier = std::time::SystemTime::now() - Duration::from_secs(600);
    fs::File::options()
        .write(true)
        .open(&copy)
        .unwrap()
        .set_modified(earlier)
        .unwrap();
    let mut lock = SessionLock::of_this_window("Song", Some(&song)).unwrap();
    lock.pid = u32::MAX;
    let folder = copy.parent().unwrap();
    fs::write(folder.join("session.lock"), lock.to_json().to_string()).unwrap();
    let sessions = scan_sessions(&rig.studio.recovery.autosaves_root());
    let (summary, _) = sessions[0].recovery_detail(unix_now());
    assert!(
        summary.ends_with("the song's file is newer than this copy."),
        "{summary}"
    );
}

#[test]
fn the_start_looks_beside_the_window_and_discard_ends_the_offer() {
    let cut = cut_off("rescue-thread");
    cut.unfinish();
    let mut next = Studio::with_sample_rate(RATE);
    next.recovery.set_state_root(cut.rig.take.dir.join("state"));
    next.recovery.refresh_sessions();
    let deadline = Instant::now() + Duration::from_secs(10);
    while next.recovery.still_looking() {
        assert!(Instant::now() < deadline, "the rows never came");
        std::thread::sleep(Duration::from_millis(2));
    }
    let session = next.recovery.sessions()[0].clone();
    assert!(matches!(session.takes[0].found, TakeFound::Back { .. }));

    next.discard_session(&session);
    next.recovery.takes.finish(Duration::from_secs(10));
    assert!(cut.note_files().is_empty());
    assert!(cut.rig.paths.iter().all(|path| path.is_file()));
    assert!(session.newest.unwrap().path.is_file());
}

/// The second around Stop. Whatever was written when Rusty died, each take is
/// there exactly once, also after one more start.
#[test]
fn a_kill_at_every_step_around_stop_keeps_each_take_once() {
    for step in [
        "ending",
        "named",
        "autosave half written",
        "autosave written",
    ] {
        let cut = cut_off(&format!("rescue-stop-{}", step.replace(' ', "-")));
        let stamp = unix_now() + 5;
        let lock = fs::read(cut.folder.join("session.lock")).unwrap();
        let song = ProjectSnapshot::new(&cut.rig.studio.project)
            .to_json(false)
            .unwrap();
        match step {
            "ending" => cut.unfinish(),
            "autosave half written" => {
                let torn = cut.folder.join(format!("autosave-{stamp}.rusty"));
                fs::write(torn, &song[..song.len() / 2]).unwrap();
            }
            "autosave written" => {
                write_autosave(&cut.folder, &song, stamp, 5).unwrap();
            }
            _ => {}
        }
        fs::write(cut.folder.join("session.lock"), lock).unwrap();
        for start in 1..=2 {
            let session = cut.start().remove(0);
            let newest = session.newest.as_ref().unwrap();
            assert_as_stopped(&clips_in(&newest.path), &cut.stopped);
            assert!(!session.newer_damaged, "{step}, start {start}");
        }
    }
}

/// RECOVER gives him the copy. What is not in it is offered again.
#[test]
fn recover_keeps_the_note_of_a_take_that_was_not_put_back() {
    let cut = cut_off("rescue-recover-left");
    cut.unfinish();
    cut.change_note(|note| note.loop_pass = Some((0, 48_000)));
    let session = cut.start().remove(0);
    let mut next = Studio::with_sample_rate(RATE);
    next.recovery.set_state_root(cut.rig.take.dir.join("state"));

    assert!(next.recover_session(&session), "{:?}", next.error);
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    while next.recovery.autosave_job().is_some() {
        assert!(Instant::now() < deadline, "no autosave: {:?}", next.error);
        std::thread::sleep(Duration::from_millis(2));
        next.poll_autosave(&ctx);
    }
    next.recovery.takes.finish(Duration::from_secs(10));
    assert!(read_session_lock(&session.dir).is_none(), "settled");
    assert_eq!(cut.note_files().len(), 1);

    let again = cut.start();
    assert!(
        again
            .iter()
            .flat_map(|session| &session.takes)
            .any(|take| matches!(take.found, TakeFound::Left { .. })),
        "{again:?}"
    );
}

/// A window that closed cleanly can leave a note behind whose take is in the
/// song. The lock that was restored to offer it goes again.
#[test]
fn a_note_with_nothing_to_offer_leaves_no_row() {
    let cut = cut_off("rescue-stale-note");
    let song = ProjectSnapshot::new(&cut.rig.studio.project)
        .to_json(false)
        .unwrap();
    write_autosave(&cut.folder, &song, unix_now() + 5, 5).unwrap();
    fs::remove_file(cut.folder.join("session.lock")).unwrap();
    let sessions = cut.start();
    assert!(sessions.is_empty(), "{sessions:?}");
    assert!(cut.note_files().is_empty());
    assert!(!cut.folder.join("session.lock").exists());
}
