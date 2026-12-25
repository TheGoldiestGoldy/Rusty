// SPDX-License-Identifier: GPL-3.0-or-later
// What the recovery state must keep doing: what a project change resets and
// keeps, when an autosave starts, and which lock and session rows change.

use super::*;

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
            project: name.into(),
            path: None,
            written: 1,
        },
        newest: None,
        newer_damaged: false,
        live: false,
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

#[test]
fn quitting_a_saved_song_writes_no_autosave_and_releases_the_lock() {
    let dir = root("quit-clean");
    let mut studio = studio_in(&dir);
    studio.write_own_lock();
    let lock = studio.autosave_dir().join("session.lock");
    assert!(lock.is_file());
    assert!(!studio.autosave_take_before_exit());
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
    studio.project.name = "Renamed".into();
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
