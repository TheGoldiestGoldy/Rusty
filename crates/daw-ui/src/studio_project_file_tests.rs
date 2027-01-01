// SPDX-License-Identifier: GPL-3.0-or-later
// The project file on disk: other windows, other writers, older formats.

use super::*;

fn root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rusty-file-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn studio_in(root: &Path) -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.recovery.set_state_root(root.join("state"));
    studio.settings.config_dir = Some(root.join("config"));
    studio
}

fn bytes_of(name: &str) -> Vec<u8> {
    daw_core::project_to_json(&Project::new(name, Tempo::default()), true).unwrap()
}

fn older_bytes(name: &str) -> Vec<u8> {
    let mut value: serde_json::Value = serde_json::from_slice(&bytes_of(name)).unwrap();
    value["schema_version"] = 18.into();
    serde_json::to_vec(&value).unwrap()
}

fn hold(studio: &Studio, song: &Path, pid: u32, start_time: u64) {
    let dir = studio.recovery.autosaves_root().join("holder");
    fs::create_dir_all(&dir).unwrap();
    let lock = SessionLock {
        pid,
        start_time,
        boot: None,
        project: "Song".into(),
        path: Some(song.to_path_buf()),
        written: unix_now(),
    };
    fs::write(dir.join("session.lock"), lock.to_json().to_string()).unwrap();
}

#[test]
fn a_project_open_in_another_window_opens_read_only() {
    let dir = root("held");
    let song = dir.join("Song.rusty");
    let bytes = bytes_of("Song");
    fs::write(&song, &bytes).unwrap();
    let mut studio = studio_in(&dir);
    let parent = std::os::unix::process::parent_id();
    hold(&studio, &song, parent, process_start_time(parent).unwrap());

    assert!(!studio.load_project_path(song.clone()));
    assert_eq!(studio.read_only.as_deref(), Some(OPEN_ELSEWHERE));
    assert!(
        studio
            .error
            .as_deref()
            .unwrap()
            .contains("another Rusty window")
    );
    studio.start_save(song.clone());
    assert!(studio.save_job.is_none());
    assert_eq!(fs::read(&song).unwrap(), bytes);
    // A viewer must not hold the file against its owner.
    assert_eq!(
        read_session_lock(&studio.autosave_dir()).unwrap().path,
        None
    );

    // The owner is gone: its lock no longer blocks.
    hold(&studio, &song, u32::MAX, 1);
    assert!(studio.load_project_path(song), "{:?}", studio.error);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_ended_process_is_not_alive_before_its_parent_collects_it() {
    let mut child = Command::new("true").spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while process_start_time(child.id()).is_some() {
        assert!(
            Instant::now() < deadline,
            "an ended process counts as alive"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    child.wait().unwrap();
}

#[test]
fn a_file_someone_else_wrote_is_not_replaced_without_a_yes() {
    let dir = root("changed");
    let song = dir.join("Song.rusty");
    fs::write(&song, bytes_of("Song")).unwrap();
    let mut studio = studio_in(&dir);
    assert!(studio.load_project_path(song.clone()));
    assert_eq!(studio.changed_on_disk(&song), None);
    let theirs = bytes_of("Written by someone else");
    atomic_save_project(&song, &theirs).unwrap();

    let now = studio
        .changed_on_disk(&song)
        .expect("the change was missed");
    // The save thread checks again, for a write after the question.
    studio.start_save(song.clone());
    studio.wait_for_save();
    assert_eq!(studio.error.take().as_deref(), Some(CHANGED_DURING_SAVE));
    studio.finish_replace_choice(song.clone(), None, now, Answer::Cancelled);
    assert!(studio.save_job.is_none());
    assert_eq!(fs::read(&song).unwrap(), theirs);

    studio.finish_replace_choice(song.clone(), None, now, Answer::Confirmed(Vec::new()));
    studio.wait_for_save();
    assert_eq!(studio.error, None);
    assert_ne!(fs::read(&song).unwrap(), theirs);
    // Our own save is not someone else's.
    assert_eq!(studio.changed_on_disk(&song), None);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_first_save_in_a_newer_format_keeps_the_original_file() {
    let dir = root("format");
    let song = dir.join("Song/Song.rusty");
    let backups = dir.join("Song/backups");
    fs::create_dir_all(&backups).unwrap();
    let original = older_bytes("Song");
    fs::write(&song, &original).unwrap();
    fs::write(backups.join("Song.v18.rusty"), b"an earlier backup").unwrap();
    let mut studio = studio_in(&dir);
    assert!(studio.load_project_path(song.clone()), "{:?}", studio.error);
    for _ in 0..2 {
        studio.start_save(song.clone());
        studio.wait_for_save();
        assert_eq!(studio.error, None);
    }
    assert_eq!(
        daw_core::migrate::file_schema_version(&fs::read(&song).unwrap()),
        Ok(daw_core::CURRENT_SCHEMA_VERSION)
    );
    assert_eq!(
        fs::read(backups.join("Song.v18.rusty")).unwrap(),
        b"an earlier backup"
    );
    assert_eq!(
        fs::read(backups.join("Song.v18-2.rusty")).unwrap(),
        original
    );
    assert_eq!(
        fs::read_dir(&backups).unwrap().count(),
        2,
        "one copy per format"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn without_a_backup_the_older_file_is_not_replaced() {
    let dir = root("no-backup");
    let song = dir.join("Song/Song.rusty");
    fs::create_dir_all(song.parent().unwrap()).unwrap();
    let original = older_bytes("Song");
    fs::write(&song, &original).unwrap();
    fs::write(dir.join("Song/backups"), b"a file where the folder belongs").unwrap();
    let mut studio = studio_in(&dir);
    assert!(studio.load_project_path(song.clone()), "{:?}", studio.error);
    studio.dirty = true;
    studio.start_save(song.clone());
    studio.wait_for_save();
    assert!(studio.error.as_deref().unwrap().contains("backups"));
    assert!(studio.dirty);
    assert_eq!(fs::read(&song).unwrap(), original);
    fs::remove_dir_all(dir).unwrap();
}
