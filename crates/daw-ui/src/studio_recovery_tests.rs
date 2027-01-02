// SPDX-License-Identifier: GPL-3.0-or-later
// What the recovery state must keep doing: what a project change resets and
// keeps, when an autosave starts, and which lock and session rows change.

use super::*;
use crate::studio::backup_tests::finish_autosave;
use std::process::Stdio;

fn root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rusty-recovery-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn studio_in(root: &Path) -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.recovery.state_root = Some(root.join("state"));
    studio.settings.config_dir = Some(root.join("config"));
    studio
}

fn session(dir: PathBuf, name: &str) -> StaleSession {
    StaleSession {
        dir,
        lock: SessionLock {
            pid: u32::MAX,
            start_time: 1,
            boot: None,
            project: name.into(),
            path: None,
            written: 1,
        },
        newest: None,
        newer_damaged: false,
        live: false,
        takes: Vec::new(),
        song_newer: false,
    }
}

#[test]
fn a_new_project_restarts_the_autosave_clock_and_keeps_what_outlives_a_project() {
    let dir = root("reset");
    let mut studio = studio_in(&dir);
    studio.templates.set_root(dir.join("Templates"));
    let entry = AutosaveEntry {
        path: dir.join("a.rusty"),
        written: 1,
        bytes: 1,
        preview: None,
    };
    studio.recovery.recover_list = Some(vec![entry.clone()]);
    studio.recovery.pending_sessions = vec![session(dir.join("s"), "S")];
    studio.recovery.show_sessions = true;
    studio.recovery.session_saved_as = Some(dir.join("s"));
    studio.recovery.deferred_instance_cleanup = vec![dir.join("later")];
    studio.open_template_save();
    let instance = dir.join("Templates/.instances/old");
    fs::create_dir_all(&instance).unwrap();
    studio.recovery.template_instance = Some(instance.clone());
    studio.recovery.autosaved_revision = 99;
    let before = Instant::now() - Duration::from_secs(3600);
    studio.recovery.last_autosave = before;

    assert!(studio.install_project(
        dir.join("next.rusty"),
        Project::new("Next", Tempo::default()),
        HashMap::new(),
        Vec::new()
    ));

    assert_eq!(
        studio.recovery.autosaved_revision,
        studio.history.revision()
    );
    assert!(studio.recovery.last_autosave > before);
    assert_eq!(studio.recovery.template_instance, None);
    assert!(!instance.exists());

    assert_eq!(studio.recovery.state_root, Some(dir.join("state")));
    assert_eq!(
        studio.templates.root(),
        Some(dir.join("Templates").as_path())
    );
    assert_eq!(studio.recovery.recover_list, Some(vec![entry]));
    assert_eq!(studio.recovery.pending_sessions.len(), 1);
    assert!(studio.recovery.show_sessions);
    assert_eq!(studio.recovery.session_saved_as, Some(dir.join("s")));
    assert_eq!(
        studio.recovery.deferred_instance_cleanup,
        [dir.join("later")]
    );
    assert!(studio.templates.dialog_open());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_autosave_waits_for_a_change_and_for_a_minute() {
    let dir = root("due");
    let mut studio = studio_in(&dir);
    let ctx = egui::Context::default();
    studio.recovery.last_autosave = Instant::now() - Duration::from_secs(61);

    studio.poll_autosave(&ctx);
    assert!(studio.recovery.autosave_job.is_none(), "a saved song");

    studio.dirty = true;
    studio.recovery.autosaved_revision = studio.history.revision();
    studio.poll_autosave(&ctx);
    assert!(
        studio.recovery.autosave_job.is_none(),
        "nothing new to save"
    );

    studio.recovery.autosaved_revision = studio.history.revision().wrapping_add(1);
    studio.recovery.last_autosave = Instant::now();
    studio.poll_autosave(&ctx);
    assert!(studio.recovery.autosave_job.is_none(), "too soon");

    studio.recovery.last_autosave = Instant::now() - Duration::from_secs(61);
    studio.poll_autosave(&ctx);
    let revision = studio.history.revision();
    assert_eq!(
        studio.recovery.autosave_job.as_ref().unwrap().revision,
        Some(revision)
    );
    assert!(studio.recovery.last_autosave.elapsed() < Duration::from_secs(60));
    let deadline = Instant::now() + Duration::from_secs(10);
    while studio.recovery.autosave_job.is_some() {
        assert!(Instant::now() < deadline, "autosave did not finish");
        std::thread::sleep(Duration::from_millis(5));
        studio.poll_autosave(&ctx);
    }
    assert!(studio.error.is_none(), "{:?}", studio.error);
    assert_eq!(studio.recovery.autosaved_revision, revision);
    assert_eq!(list_autosaves(&studio.autosave_dir()).len(), 1);
    assert_eq!(
        studio.recovery.current_lock_dir,
        Some(studio.autosave_dir())
    );
    fs::remove_dir_all(dir).unwrap();
}

/// A long take is no time without a recovery copy.
#[test]
fn an_autosave_runs_during_an_audio_take() {
    let dir = root("take-runs");
    let mut studio = studio_in(&dir);
    let ctx = egui::Context::default();
    studio.recorder = Some(crate::studio::studio_drum_kits::drum_kits_tests::audio_take(1));
    studio.project.tracks[0].volume = 0.25;
    studio.dirty = true;
    studio.history.sync(&mut studio.project);
    studio.recovery.last_autosave = Instant::now() - Duration::from_secs(61);
    finish_autosave(&mut studio);
    let written = studio.recovery.last_autosave_file().unwrap();
    let song = daw_core::load_project_bytes(&fs::read(written).unwrap()).unwrap();
    assert_eq!(song.project.tracks[0].volume, 0.25);

    studio.recovery.last_autosave = Instant::now() - Duration::from_secs(61);
    studio.poll_autosave(&ctx);
    assert!(
        studio.recovery.autosave_job.is_none(),
        "one without a new edit"
    );
    assert!(studio.recorder.is_some());
    fs::remove_dir_all(dir).unwrap();
}

/// Writing the lock waits for the disk, and the window with it. So an
/// autosave during a take leaves a lock alone that says the same already.
#[test]
fn an_autosave_does_not_write_the_same_lock_again() {
    use std::os::unix::fs::MetadataExt;
    let dir = root("same-lock");
    // A song without a file keeps its folder when its name changes.
    let mut studio = studio_in(&dir);
    studio.write_own_lock();
    let folder = studio.autosave_dir();
    let inode = || fs::metadata(folder.join("session.lock")).unwrap().ino();
    let first = inode();

    studio.recorder = Some(crate::studio::studio_drum_kits::drum_kits_tests::audio_take(1));
    studio.dirty = true;
    studio.recovery.forget_autosaved_revision();
    studio.recovery.last_autosave = Instant::now() - Duration::from_secs(61);
    finish_autosave(&mut studio);
    assert_eq!(inode(), first, "the same lock was written again");
    assert!(lock_is_ours(&folder));

    // What it says has changed: the name, the file, or that it is gone.
    studio.project.name = "Renamed".into();
    studio.write_own_lock();
    assert_ne!(inode(), first);
    assert_eq!(read_session_lock(&folder).unwrap().project, "Renamed");
    fs::remove_file(folder.join("session.lock")).unwrap();
    studio.write_own_lock();
    assert!(lock_is_ours(&folder));
    let song = dir.join("Song.rusty");
    studio.project_path = Some(song.clone());
    studio.write_own_lock();
    let lock = read_session_lock(&studio.autosave_dir()).unwrap();
    assert_eq!(lock.path, Some(song));
    assert!(!folder.join("session.lock").exists());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn quitting_a_saved_song_writes_no_autosave_and_releases_the_lock() {
    let dir = root("quit-clean");
    let mut studio = studio_in(&dir);
    studio.write_own_lock();
    let lock = studio.autosave_dir().join("session.lock");
    assert!(lock.is_file());
    assert!(!studio.autosave_before_exit());
    studio.close_session(true);
    assert!(!lock.exists());
    assert!(list_autosaves(&studio.autosave_dir()).is_empty());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn moving_the_lock_removes_only_the_lock_this_window_left_behind() {
    let dir = root("move-lock");
    let mut studio = studio_in(&dir);
    studio.write_own_lock();
    let first = studio.autosave_dir();
    studio.project_path = Some(dir.join("Renamed.rusty"));
    studio.write_own_lock();
    let second = studio.autosave_dir();
    assert_ne!(first, second);
    assert!(!first.join("session.lock").exists());
    assert!(second.join("session.lock").is_file());
    assert_eq!(studio.recovery.current_lock_dir, Some(second));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_finished_recovered_copy_removes_only_its_own_session_row() {
    let dir = root("saved-as");
    let mut studio = studio_in(&dir);
    studio.recovery.pending_sessions =
        vec![session(dir.join("a"), "A"), session(dir.join("b"), "B")];
    studio.recovery.show_sessions = true;
    studio.recovery.session_saved_as = Some(dir.join("b"));
    let ctx = eg_test_context();
    let _ = ctx.run(egui::RawInput::default(), |ctx| studio.sessions_window(ctx));
    assert_eq!(studio.recovery.session_saved_as, None);
    assert_eq!(studio.recovery.pending_sessions.len(), 1);
    assert_eq!(studio.recovery.pending_sessions[0].lock.project, "A");
    assert!(
        !studio.recovery.show_sessions,
        "a recovered copy returns to the editor"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_template_dialog_names_the_song_or_lists_the_templates() {
    let dir = root("dialog");
    let mut studio = studio_in(&dir);
    studio.templates.set_root(dir.join("Templates"));
    studio.project.name = "Beat".into();
    studio.open_template_save();
    let ui = studio.templates.dialog().unwrap();
    assert_eq!(ui.mode, TemplateMode::Save);
    assert_eq!(ui.name, "Beat template");
    assert_eq!(studio.templates.scans(), 0);

    studio.save_as_template("Drums").unwrap();
    studio.templates.open_new();
    let ui = studio.templates.dialog().unwrap();
    assert_eq!(ui.mode, TemplateMode::New);
    assert_eq!(ui.name, "");
    assert_eq!(ui.entries.len(), 1);
    assert_eq!(ui.entries[0].slug, "Drums");
    assert_eq!(studio.templates.scans(), 2);
    fs::remove_dir_all(dir).unwrap();
}

fn song_bytes(studio: &Studio) -> Vec<u8> {
    daw_core::project_to_json(&studio.project, false).unwrap()
}

#[test]
fn unsaved_songs_with_one_name_never_share_an_autosave_folder() {
    let dir = root("own-folder");
    let mut first = studio_in(&dir);
    let second = studio_in(&dir);
    assert_eq!(first.project.name, second.project.name);
    let folder = first.autosave_dir();
    assert_ne!(folder, second.autosave_dir());
    first.project.name = "Renamed".into();
    assert_eq!(first.autosave_dir(), folder, "one session, one folder");
    assert!(first.install_unsaved_project(Studio::empty_project()));
    assert_ne!(first.autosave_dir(), folder, "the next song starts its own");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_crashed_sessions_autosaves_survive_later_work_on_the_same_song() {
    let dir = root("crashed-song");
    let mut studio = studio_in(&dir);
    studio.project_path = Some(dir.join("Song.rusty"));
    let crashed = studio.autosave_dir();
    let bytes = song_bytes(&studio);
    for written in [100, 200, 300] {
        write_autosave(&crashed, &bytes, written, 5).unwrap();
    }
    let lock = session(crashed.clone(), "Song").lock;
    fs::write(crashed.join("session.lock"), lock.to_json().to_string()).unwrap();

    let own = studio.autosave_dir();
    assert_ne!(own, crashed);
    write_autosave(&crashed, &bytes, 400, 1).unwrap();
    assert_eq!(
        list_autosaves(&crashed).len(),
        4,
        "rotation removed evidence"
    );
    studio.write_own_lock();
    assert!(lock_is_ours(&own));
    // Dismissing hides the offer for this run only.
    studio.recovery.refresh_sessions();
    studio.recovery.remove_session(0);
    studio.recovery.refresh_sessions();
    assert!(
        studio
            .recovery
            .sessions()
            .iter()
            .any(|s| s.dir == crashed && s.can_recover())
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn recover_lists_folders_from_before_sessions_had_their_own() {
    let dir = root("legacy-folder");
    let mut studio = studio_in(&dir);
    let bytes = song_bytes(&studio);
    let folders = studio.recovery.autosaves_root();
    let name = studio.project.name.clone();
    write_autosave(&folders.join(autosave_folder(&name, &name)), &bytes, 100, 5).unwrap();
    write_autosave(&folders.join("session-00000000000000ff"), &bytes, 200, 5).unwrap();
    // Another window is still working in this one.
    let live = folders.join("session-00000000000000aa");
    write_autosave(&live, &bytes, 300, 5).unwrap();
    let mut lock = session(live.clone(), "Live").lock;
    lock.pid = std::os::unix::process::parent_id();
    lock.start_time = process_start_time(lock.pid).unwrap();
    fs::write(live.join("session.lock"), lock.to_json().to_string()).unwrap();

    studio.recover_autosave();
    let written: Vec<u64> = studio
        .recovery
        .recover_list()
        .unwrap()
        .iter()
        .map(|entry| entry.written)
        .collect();
    assert_eq!(written, [200, 100]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn closed_sessions_leave_no_empty_folders_and_never_cost_another_its_song() {
    let dir = root("many-launches");
    let mut first = studio_in(&dir);
    first.write_own_lock();
    let song = write_autosave(&first.autosave_dir(), &song_bytes(&first), 100, 5).unwrap();
    first.recovery.release_own_lock();
    for _ in 0..30 {
        let mut studio = studio_in(&dir);
        studio.write_own_lock();
        assert!(studio.install_unsaved_project(Studio::empty_project()));
        studio.write_own_lock();
        write_autosave(&studio.autosave_dir(), &song_bytes(&studio), 200, 5).unwrap();
        let _ = fs::remove_file(studio.autosave_dir().join("autosave-200.rusty"));
        studio.recovery.release_own_lock();
    }
    assert!(song.is_file(), "later launches deleted a song");
    let folders = fs::read_dir(first.recovery.autosaves_root()).unwrap();
    assert_eq!(folders.count(), 1, "empty folders are left behind");
    fs::remove_dir_all(dir).unwrap();
}

/// Mark the lock in `folder` as one whose process has ended.
fn crash(folder: &Path) {
    let mut lock = read_session_lock(folder).expect("no lock");
    lock.pid = u32::MAX;
    fs::write(folder.join("session.lock"), lock.to_json().to_string()).unwrap();
}

#[test]
fn a_second_crash_right_after_a_recovery_still_offers_the_song() {
    for autosaved in [false, true] {
        let dir = root(&format!("second-crash-{autosaved}"));
        let mut studio = studio_in(&dir);
        studio.project.name = "Precious".into();
        let folder = studio.autosave_dir();
        write_autosave(&folder, &song_bytes(&studio), 100, 5).unwrap();
        studio.write_own_lock();
        crash(&folder);

        let mut second = studio_in(&dir);
        second.recovery.refresh_sessions();
        let session = second.recovery.sessions()[0].clone();
        assert!(second.recover_session(&session), "{:?}", second.error);
        if autosaved {
            finish_autosave(&mut second);
            assert!(!folder.join("session.lock").exists(), "offered twice");
        }
        crash(&second.autosave_dir());
        let offered = scan_sessions(&second.recovery.autosaves_root());
        let songs: Vec<_> = offered.iter().filter_map(|s| s.newest.as_ref()).collect();
        assert!(!songs.is_empty(), "the song is offered no more");
        let bytes = fs::read(&songs[0].path).unwrap();
        let song = daw_core::load_project_bytes(&bytes).unwrap().project;
        assert_eq!(song.name, "Precious");
        // The autosave of the second window may still be on its way.
        finish_autosave(&mut second);
        fs::remove_dir_all(dir).unwrap();
    }
}

/// A session folder whose Rusty has ended, with autosaves from these seconds.
fn ended_session(studio: &Studio, folder: &str, lock: SessionLock, autosaves: &[u64]) -> PathBuf {
    let dir = studio.recovery.autosaves_root().join(folder);
    fs::create_dir_all(&dir).unwrap();
    for written in autosaves {
        let bytes = song_bytes(studio);
        atomic_save_project(&dir.join(format!("autosave-{written}.rusty")), &bytes).unwrap();
    }
    fs::write(dir.join("session.lock"), lock.to_json().to_string()).unwrap();
    dir
}

#[test]
fn opening_read_only_keeps_the_offer() {
    let dir = root("read-only-offer");
    let mut studio = studio_in(&dir);
    let song = dir.join("Song.rusty");
    fs::write(&song, song_bytes(&studio)).unwrap();
    let mut lock = session(PathBuf::new(), "Song").lock;
    lock.path = Some(song);
    let folder = ended_session(&studio, "song", lock.clone(), &[100]);

    studio.recovery.refresh_sessions();
    let offered = studio.recovery.sessions()[0].clone();
    assert!(
        studio.open_session_read_only(&offered),
        "{:?}",
        studio.error
    );
    assert!(studio.read_only.is_some());
    assert!(
        lock_is_ours(&studio.autosave_dir()),
        "it has its own folder"
    );
    // Its own autosaves push none of the other session's out.
    write_autosave(&folder, &song_bytes(&studio), 200, 1).unwrap();
    assert_eq!(list_autosaves(&folder).len(), 2);
    fs::remove_file(folder.join("autosave-200.rusty")).unwrap();

    let mut next = studio_in(&dir);
    next.recovery.refresh_sessions();
    let again = next.recovery.sessions().iter().find(|s| s.dir == folder);
    let again = again.expect("the newer copy is offered no more");
    assert_eq!(again.newest, offered.newest);
    assert_eq!(again.lock, lock);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_session_without_an_autosave_shows_nothing() {
    let dir = root("nothing-to-offer");
    let mut studio = studio_in(&dir);
    let dead = session(PathBuf::new(), "Song").lock;
    let unsaved = ended_session(&studio, "session-00000000000000ab", dead.clone(), &[]);
    let saved = ended_session(&studio, "song", dead.clone(), &[]);
    let keep = saved.join("notes.txt");
    fs::write(&keep, b"not ours").unwrap();
    let mut open = dead.clone();
    open.pid = std::os::unix::process::parent_id();
    open.start_time = process_start_time(open.pid).unwrap();
    let running = ended_session(&studio, "running", open.clone(), &[]);

    studio.recovery.refresh_sessions();
    let rows: Vec<_> = studio.recovery.sessions().iter().map(|s| &s.dir).collect();
    assert_eq!(rows, [&running], "only the other window has a row");
    assert!(!unsaved.exists(), "the next start looks at it again");
    assert_eq!(read_session_lock(&saved), None);
    assert!(keep.is_file());
    assert_eq!(read_session_lock(&running), Some(open));

    fs::remove_dir_all(&running).unwrap();
    studio.recovery.refresh_sessions();
    assert!(!studio.recovery.sessions_open(), "a window without a row");

    // A damaged copy is something to tell.
    let damaged = ended_session(&studio, "damaged", dead, &[]);
    fs::write(damaged.join("autosave-300.rusty"), b"partial").unwrap();
    studio.recovery.refresh_sessions();
    assert_eq!(studio.recovery.sessions().len(), 1);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_session_used_last_stands_first() {
    let dir = root("used-last");
    let mut studio = studio_in(&dir);
    let begun = |written| SessionLock {
        written,
        ..session(PathBuf::new(), "Song").lock
    };
    // The lock says when a session began. This one began first and went on.
    let used_last = ended_session(&studio, "a", begun(100), &[400, 900]);
    let begun_last = ended_session(&studio, "b", begun(500), &[600]);
    let oldest = ended_session(&studio, "c", begun(50), &[60]);
    studio.recovery.refresh_sessions();
    let rows: Vec<_> = studio.recovery.sessions().iter().map(|s| &s.dir).collect();
    assert_eq!(rows, [&used_last, &begun_last, &oldest]);
    fs::remove_dir_all(dir).unwrap();
}

/// A lock in Johnny's folder names process 7 with start time 21. On his
/// computer that is always a part of the kernel, so the session looked open
/// at every start.
#[test]
fn a_lock_of_another_boot_or_another_program_is_not_still_open() {
    let dir = root("other-boot");
    let studio = studio_in(&dir);
    let now = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
    let now = Some(now.trim().to_owned());
    let before = Some("00000000-0000-0000-0000-000000000000".to_owned());
    let lock = |pid, boot: &Option<String>| SessionLock {
        pid,
        start_time: process_start_time(pid).unwrap(),
        boot: boot.clone(),
        ..session(PathBuf::new(), "Song").lock
    };
    // The process that started this test stands for another window.
    let window = std::os::unix::process::parent_id();
    let mut other = Command::new("sleep").arg("60").spawn().unwrap();
    assert!(lock_is_live(&lock(window, &None)), "a lock from before");
    assert!(lock_is_live(&lock(window, &now)));
    assert!(!lock_is_live(&lock(window, &before)), "another boot");
    assert!(!lock_is_live(&lock(other.id(), &None)), "another program");
    assert!(!lock_is_live(&lock(other.id(), &now)), "another program");

    // The installed program and a build from source are both Rusty, whichever
    // of them asks. Taking a recording one for dead would rewrite its take.
    for name in ["rusty", "daw-ui"] {
        let mut named = Command::new("sh")
            .arg("-c")
            .arg(format!("printf {name} > /proc/$$/comm; echo; read line"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut named_itself = [0];
        std::io::Read::read_exact(named.stdout.as_mut().unwrap(), &mut named_itself).unwrap();
        assert!(lock_is_live(&lock(named.id(), &now)), "{name}");
        named.kill().unwrap();
        named.wait().unwrap();
    }

    // So its work is offered instead of a window that nobody can find.
    ended_session(&studio, "a", lock(other.id(), &None), &[100]);
    ended_session(&studio, "b", lock(window, &before), &[100]);
    let sessions = scan_sessions(&studio.recovery.autosaves_root());
    assert_eq!(sessions.len(), 2);
    assert!(sessions.iter().all(StaleSession::can_recover));

    // Nor is a lock with this very process number and start time ours.
    let own = ended_session(&studio, "c", lock(std::process::id(), &before), &[]);
    assert!(!lock_is_ours(&own));
    other.kill().unwrap();
    other.wait().unwrap();
    fs::remove_dir_all(dir).unwrap();

    // What a window writes says which boot it belongs to.
    let dir = root("own-boot");
    write_session_lock(&dir, "Song", None).unwrap();
    assert_eq!(read_session_lock(&dir).unwrap().boot, now);
    assert!(lock_is_ours(&dir));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_failed_autosave_of_plugin_values_is_tried_again() {
    let dir = root("values-retry");
    let mut studio = studio_in(&dir);
    let values = vec![daw_core::plugin_state::PendingPluginValues {
        track: 1,
        insert: 2,
        bundle: "/x.clap".into(),
        class_id: String::new(),
        values: vec![(7, 0.9)],
    }];
    // A file where the folder belongs.
    let folder = studio.autosave_dir();
    fs::create_dir_all(folder.parent().unwrap()).unwrap();
    fs::write(&folder, b"in the way").unwrap();
    let revision = studio.history.revision();
    for works in [false, true] {
        let snapshot = studio.history.snapshot(&mut studio.project);
        studio.recovery.set_values_being_written(values.clone());
        studio
            .recovery
            .start_autosave(snapshot, revision, folder.clone(), 5);
        while matches!(studio.recovery.poll_autosave_job(), AutosavePoll::Running) {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(studio.recovery.values_in_autosave() == values, works);
        let _ = fs::remove_file(&folder);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn recover_lists_the_newest_song_of_every_unsaved_session() {
    let dir = root("every-session");
    let mut studio = studio_in(&dir);
    let bytes = song_bytes(&studio);
    let folders = studio.recovery.autosaves_root();
    let old = folders.join("session-00000000000000aa");
    write_autosave(&old, &bytes, 100, 5).unwrap();
    for (name, from) in [("bb", 1_000), ("cc", 2_000), ("dd", 3_000)] {
        let folder = folders.join(format!("session-00000000000000{name}"));
        for second in 0..5 {
            write_autosave(&folder, &bytes, from + second, 5).unwrap();
        }
    }
    studio.recover_autosave();
    let list = studio.recovery.recover_list().unwrap();
    assert_eq!(list.len(), 10);
    assert_eq!(list[0].written, 3_004);
    assert_eq!(list[9].written, 100, "the oldest session was pushed out");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn autosaves_wait_while_the_question_is_about_one_of_them() {
    let dir = root("chosen");
    let mut studio = studio_in(&dir);
    studio.dirty = true;
    studio.recovery.forget_autosaved_revision();
    studio.recovery.last_autosave -= Duration::from_secs(120);
    let ctx = egui::Context::default();
    studio.new_project_prompt = Some(NewProjectTarget::Autosave(dir.join("a.rusty")));
    studio.poll_autosave(&ctx);
    assert!(studio.recovery.autosave_job.is_none());
    studio.new_project_prompt = None;
    studio.poll_autosave(&ctx);
    assert!(studio.recovery.autosave_job.is_some());
    finish_autosave(&mut studio);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_failed_autosave_after_a_recovery_is_tried_again() {
    let dir = root("recover-retry");
    let mut studio = studio_in(&dir);
    let song = write_autosave(&dir.join("old"), &song_bytes(&studio), 100, 5).unwrap();
    assert!(studio.recover_from(song));
    // As if that autosave had failed: nothing holds the song yet.
    studio.recovery.autosave_job = None;
    let revision = studio.history.revision();
    assert!(!matches!(
        studio.recovery.autosave_due(revision),
        AutosaveDue::Saved
    ));
    let _ = fs::remove_dir_all(dir);
}

/// The rows of RECOVER SESSION hold the keyboard and are no text field. Undo
/// and redo must not change the song behind that window, as Delete does not,
/// and the status line says why. So it is behind a note tool and a question.
#[test]
fn undo_and_redo_behind_a_window_leave_the_song_alone_and_say_why() {
    use egui::{Event, Key, Modifiers};
    let dir = root("undo-behind");
    let mut studio = studio_in(&dir);
    let track = Track::new(1, "Keys", TrackKind::Midi);
    let (volume, pan) = (track.volume, track.pan);
    studio.project.tracks.push(track);
    studio.history = ProjectHistory::new(&studio.project);
    let step = |studio: &mut Studio, edit: fn(&mut Track)| {
        edit(&mut studio.project.tracks[0]);
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
    };
    step(&mut studio, |track| track.volume = 0.5);
    step(&mut studio, |track| track.pan = 0.25);
    // One step can be undone and one redone.
    studio.history_step(false);
    let now = |studio: &Studio| {
        (
            studio.project.tracks[0].volume,
            studio.project.tracks[0].pan,
        )
    };
    assert_eq!(now(&studio), (0.5, pan));

    let ctx = eg_test_context();
    let frame = |studio: &mut Studio, modifiers: Modifiers, key: Option<Key>| {
        let events = key.into_iter().flat_map(|key| {
            [true, false].map(|pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            })
        });
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 720.0))),
            focused: true,
            modifiers,
            events: events.collect(),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            studio.editor_shortcuts(ctx);
            studio.sessions_window(ctx);
            studio.draw_piano_tool_dialog(ctx);
            studio.new_project_window(ctx);
        });
    };
    let ctrl = Modifiers::COMMAND;
    let redo = Modifiers::COMMAND | Modifiers::SHIFT;
    studio.recovery.pending_sessions = vec![session(dir.join("s"), "S")];
    studio.recovery.show_sessions = true;
    frame(&mut studio, Modifiers::NONE, None);
    frame(&mut studio, Modifiers::NONE, None);
    assert!(ctx.wants_keyboard_input(), "a row has the keyboard");
    let refused = |studio: &mut Studio, front: &str| {
        for (modifiers, key, step) in [
            (ctrl, Key::Z, "undo"),
            (ctrl, Key::Y, "redo"),
            (redo, Key::Z, "redo"),
        ] {
            studio.status.clear();
            frame(studio, modifiers, Some(key));
            frame(studio, Modifiers::NONE, None);
            assert_eq!(now(studio), (0.5, pan), "{key:?} behind {front}");
            assert_eq!(
                studio.status,
                format!("{step} ignored: close the open menu or window first"),
                "{key:?} behind {front}"
            );
        }
    };
    refused(&mut studio, "recover session");
    studio.recovery.show_sessions = false;

    // These two also hold the other shortcuts, by rules of their own.
    studio.detail = Detail::Clip;
    studio.selected_clip = Some(9);
    studio.piano_tool_dialog = Some((9, PianoToolDialog::Transform(PianoTool::Legato)));
    frame(&mut studio, Modifiers::NONE, None);
    refused(&mut studio, "a note tool");
    assert!(studio.piano_tool_dialog.take().is_some());
    studio.selected_clip = None;

    studio.new_project_prompt = Some(NewProjectTarget::Blank);
    frame(&mut studio, Modifiers::NONE, None);
    refused(&mut studio, "the question about unsaved changes");
    assert!(studio.new_project_prompt.take().is_some());

    // Without a window the same keys reach the song.
    frame(&mut studio, Modifiers::NONE, None);
    frame(&mut studio, Modifiers::NONE, None);
    frame(&mut studio, ctrl, Some(Key::Y));
    assert_eq!(now(&studio), (0.5, 0.25), "redo");
    frame(&mut studio, ctrl, Some(Key::Z));
    frame(&mut studio, ctrl, Some(Key::Z));
    assert_eq!(now(&studio), (volume, pan), "undo");
    let _ = fs::remove_dir_all(&dir);
}
