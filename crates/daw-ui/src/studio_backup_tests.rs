// SPDX-License-Identifier: GPL-3.0-or-later
// Launch 230: interrupted saves, stale session locks, backup rotation,
// recover-newer selection, templates, the default template and history jumps.
// Every test works in a disposable profile under the system temp folder; no
// test reads or writes the real user profile.

#[cfg(test)]
mod backup_tests {
    use super::*;

    fn profile(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rusty-230-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn project_named(name: &str, tracks: usize) -> Project {
        let mut project = Project::new(name, Tempo::from_bpm(120.0).unwrap());
        for id in 0..tracks as u64 {
            project
                .tracks
                .push(Track::new(id + 1, format!("T{id}"), TrackKind::Midi));
        }
        project
    }

    fn bytes_of(project: &Project) -> Vec<u8> {
        daw_core::project_to_json(project, false).unwrap()
    }

    fn bytes_with_invalid_zone(mut project: Project) -> Vec<u8> {
        project.tracks[0].instrument = Some(BuiltinInstrument::sampler(Default::default()));
        let mut saved: serde_json::Value = serde_json::from_slice(&bytes_of(&project)).unwrap();
        saved["tracks"][0]["instrument"]["sampler"]["zones"] = serde_json::json!([{
            "sample": {"type": "file", "path": "piano.wav"},
            "key_low": 80,
            "key_high": 72
        }]);
        serde_json::to_vec(&saved).unwrap()
    }

    fn bytes_with_missing_audio_and_invalid_zone(mut project: Project, missing: PathBuf) -> Vec<u8> {
        project.tracks[0].clips.push(audio_clip(100, missing));
        bytes_with_invalid_zone(project)
    }

    fn audio_clip(id: u64, path: PathBuf) -> Clip {
        Clip {
            id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Audio(daw_core::model::AudioClip::new(path)),
            scale_override: None,
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
            envelopes: Vec::new(),
        }
    }

    fn studio_in(root: &Path) -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.state_root = Some(root.join("state"));
        studio.templates_root = Some(root.join("Templates"));
        studio.settings.config_dir = Some(root.join("config"));
        studio
    }

    // ---- interrupted save -------------------------------------------------

    #[test]
    fn an_interrupted_save_keeps_the_saved_file_and_offers_the_newest_complete_autosave() {
        let dir = profile("interrupted");
        let saved = dir.join("Song.rusty");
        let saved_bytes = bytes_of(&project_named("Song", 1));
        fs::write(&saved, &saved_bytes).unwrap();
        // A crash mid-save leaves only the temp file the atomic writer owns.
        let leftover = dir.join(".Song.rusty.99999.1.tmp");
        fs::write(&leftover, b"{\"name\":\"half writ").unwrap();
        // Autosaves: a complete newer one, then a newest that was cut short
        // (for example by a full disk before the writer was atomic).
        let autosaves = dir.join("autosaves");
        let complete = write_autosave(&autosaves, &bytes_of(&project_named("Song", 3)), 5_000, 5).unwrap();
        let truncated_bytes = bytes_of(&project_named("Song", 4));
        let truncated = autosaves.join("autosave-6000.rusty");
        fs::write(&truncated, &truncated_bytes[..truncated_bytes.len() / 2]).unwrap();

        let list = list_autosaves(&autosaves);
        assert_eq!(list[0].path, truncated, "newest file is the damaged one");
        assert!(list[0].preview.is_none());
        let newest = newest_valid_autosave(&list).expect("a complete autosave exists");
        assert_eq!(newest.path, complete);
        assert_eq!(newest.preview.as_ref().unwrap().tracks, 3);

        let mut studio = Studio::with_sample_rate(48_000);
        studio.recover_from(newest.path.clone());
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.project.tracks.len(), 3, "recovered contents");
        assert!(studio.project_path.is_none(), "recovery never targets the autosave");

        // Nothing the user or the crash left behind was touched.
        assert_eq!(fs::read(&saved).unwrap(), saved_bytes);
        assert_eq!(fs::read(&truncated).unwrap(), truncated_bytes[..truncated_bytes.len() / 2]);
        assert!(leftover.is_file());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_repaired_autosave_still_requires_save_as() {
        let root = profile("repair-autosave");
        let path = root.join("autosave-100.rusty");
        let bytes = bytes_with_missing_audio_and_invalid_zone(project_named("Recovered kit", 1), root.join("missing.wav"));
        fs::write(&path, &bytes).unwrap();

        let mut studio = studio_in(&root);
        studio.recover_from(path.clone());
        assert_eq!(studio.project.name, "Recovered kit");
        let warning = studio.error.as_deref().unwrap();
        assert!(warning.contains("key range 80..=72"), "{warning}");
        assert!(warning.contains("unavailable"), "{warning}");
        assert_eq!(studio.missing_media.len(), 1);
        assert!(studio.project_path.is_none() && studio.dirty, "recovery must require Save As");
        assert_eq!(fs::read(path).unwrap(), bytes);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_failed_atomic_save_leaves_the_target_and_no_temp_file() {
        let dir = profile("atomic");
        let target = dir.join("Song.rusty");
        fs::write(&target, b"original").unwrap();
        // Renaming a file onto a directory fails after the temp is written.
        let blocked = dir.join("blocked.rusty");
        fs::create_dir(&blocked).unwrap();
        assert!(atomic_save_project(&blocked, b"new").is_err());
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(!names.iter().any(|n| n.ends_with(".tmp")), "{names:?}");
        atomic_save_project(&target, b"replacement").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"replacement");
        fs::remove_dir_all(dir).unwrap();
    }

    // ---- session lock -----------------------------------------------------

    fn lock(pid: u32, start_time: u64, project: &str, path: Option<PathBuf>) -> SessionLock {
        SessionLock { pid, start_time, project: project.into(), path, written: unix_now() }
    }

    fn write_lock_file(dir: &Path, lock: &SessionLock) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("session.lock"), serde_json::to_vec(&lock.to_json()).unwrap()).unwrap();
    }

    fn recovery_frame(studio: &mut Studio, ctx: &egui::Context, key: Option<egui::Key>) -> Vec<String> {
        let events = key.into_iter().map(|key| egui::Event::Key {
            key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE,
        }).collect();
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            events, ..Default::default()
        }, |ctx| studio.sessions_window(ctx));
        output.shapes.into_iter().filter_map(|s| match s.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        }).collect()
    }

    #[test]
    fn recovery_dialog_reports_older_valid_copy_and_escape_preserves_both_files() {
        let root = profile("recovery-damaged");
        let mut studio = studio_in(&root);
        let dir = studio.autosaves_root().join("broken");
        write_lock_file(&dir, &lock(u32::MAX, 1, "Sketch", None));
        let valid = bytes_of(&project_named("Sketch", 2));
        let path = write_autosave(&dir, &valid, 100, 5).unwrap();
        let broken = dir.join("autosave-200.rusty");
        fs::write(&broken, b"partial").unwrap();
        let original_lock = fs::read(dir.join("session.lock")).unwrap();
        studio.refresh_sessions();
        let ctx = eg_test_context();
        recovery_frame(&mut studio, &ctx, None);
        let labels = recovery_frame(&mut studio, &ctx, None);
        assert!(labels.iter().any(|s| s == "newest damaged"), "{labels:?}");
        assert!(labels.iter().any(|s| s.contains("earlier valid autosave")), "{labels:?}");
        recovery_frame(&mut studio, &ctx, Some(egui::Key::Escape));
        assert!(!studio.show_sessions);
        assert_eq!(fs::read(path).unwrap(), valid);
        assert_eq!(fs::read(broken).unwrap(), b"partial");
        assert_eq!(fs::read(dir.join("session.lock")).unwrap(), original_lock);
        studio.refresh_sessions();
        assert!(studio.show_sessions);
        assert_eq!(studio.pending_sessions[0].newest.as_ref().unwrap().written, 100);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_dialog_tells_a_damaged_copy_a_lost_session_and_a_preview_apart() {
        let root = profile("recovery-three-states");
        let mut studio = studio_in(&root);
        let saved = root.join("Saved.rusty");
        fs::write(&saved, bytes_of(&project_named("Saved", 1))).unwrap();
        let session = |name: &str, path: Option<PathBuf>| {
            let dir = studio.autosaves_root().join(name);
            write_lock_file(&dir, &lock(u32::MAX, 1, name, path));
            dir
        };
        let older = session("older", None);
        write_autosave(&older, &bytes_of(&project_named("older", 1)), 100, 5).unwrap();
        fs::write(older.join("autosave-200.rusty"), b"partial").unwrap();
        let damaged = session("lost", None);
        fs::write(damaged.join("autosave-200.rusty"), b"partial").unwrap();
        session("saved", Some(saved));
        studio.refresh_sessions();
        let all = std::mem::take(&mut studio.pending_sessions);
        assert_eq!(all.len(), 3);
        let shown = |studio: &mut Studio, name: &str| {
            studio.pending_sessions = all.iter().filter(|s| s.lock.project == name).cloned().collect();
            studio.show_sessions = true;
            let ctx = eg_test_context();
            recovery_frame(studio, &ctx, None);
            recovery_frame(studio, &ctx, None)
        };
        let has = |labels: &[String], text: &str| labels.iter().any(|label| label.contains(text));

        // The latest copy is damaged, an older one is offered.
        let labels = shown(&mut studio, "older");
        assert!(has(&labels, "newest damaged") && has(&labels, "recover opens the earlier copy"), "{labels:?}");
        assert!(labels.iter().any(|label| label == "RECOVER"), "{labels:?}");

        // Nothing usable: say why, and offer no recovery.
        let labels = shown(&mut studio, "lost");
        assert!(has(&labels, "can't recover") && has(&labels, "missing or damaged"), "{labels:?}");
        assert!(has(&labels, "never saved") && has(&labels, "no file is deleted"), "{labels:?}");
        assert!(!has(&labels, "RECOVER &") && !labels.iter().any(|label| label == "RECOVER" || label == "OPEN READ-ONLY"));

        // Only the saved file is left: a preview that says how to keep a copy.
        let labels = shown(&mut studio, "saved");
        assert!(has(&labels, "open the last saved project read-only"), "{labels:?}");
        assert!(labels.iter().any(|label| label == "OPEN READ-ONLY"));
        let session = studio.pending_sessions[0].clone();
        assert!(studio.open_session_read_only(&session), "{:?}", studio.error);
        assert!(studio.read_only.is_some());
        assert!(studio.status.contains("file → save as"), "{}", studio.status);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_dialog_tabs_between_sessions_without_acting_on_the_previous_one() {
        let root = profile("recovery-keyboard");
        let mut studio = studio_in(&root);
        let stale = studio.autosaves_root().join("closed");
        let live = studio.autosaves_root().join("running");
        let mut old = lock(u32::MAX, 1, "Closed", None);
        old.written = 200;
        write_lock_file(&stale, &old);
        let backup = write_autosave(&stale, &bytes_of(&project_named("Closed", 1)), 200, 5).unwrap();
        let parent = std::os::unix::process::parent_id();
        let mut owner = lock(parent, process_start_time(parent).unwrap(), "Live", None);
        owner.written = 100;
        write_lock_file(&live, &owner);
        studio.refresh_sessions();
        let ctx = eg_test_context();
        let previous = egui::Id::new("workspace");
        ctx.memory_mut(|m| m.request_focus(previous));
        recovery_frame(&mut studio, &ctx, None);
        recovery_frame(&mut studio, &ctx, None);
        let first = ctx.memory(|m| m.focused()).unwrap();
        assert_ne!(first, previous);
        recovery_frame(&mut studio, &ctx, Some(egui::Key::Tab));
        assert_ne!(ctx.memory(|m| m.focused()), Some(first));
        recovery_frame(&mut studio, &ctx, Some(egui::Key::Enter));
        let labels = recovery_frame(&mut studio, &ctx, None);
        assert!(labels.iter().any(|s| s == "open in another window"), "{labels:?}");
        assert!(!labels.iter().any(|s| matches!(s.as_str(), "RECOVER" | "DISCARD" | "OPEN READ-ONLY")));
        recovery_frame(&mut studio, &ctx, Some(egui::Key::Escape));
        assert!(!studio.show_sessions);
        assert_eq!(ctx.memory(|m| m.focused()), Some(previous));
        assert_eq!(read_session_lock(&stale), Some(old));
        assert_eq!(read_session_lock(&live), Some(owner));
        assert!(backup.is_file());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_dialog_keeps_focus_in_the_modal_and_enter_dismisses_only_its_row() {
        let root = profile("recovery-key-dismiss");
        let mut studio = studio_in(&root);
        let parent = std::os::unix::process::parent_id();
        let owner = lock(parent, process_start_time(parent).unwrap(), "Live", None);
        let live = studio.autosaves_root().join("live");
        write_lock_file(&live, &owner);
        studio.refresh_sessions();
        let ctx = eg_test_context();
        recovery_frame(&mut studio, &ctx, None);
        recovery_frame(&mut studio, &ctx, None);
        let row = ctx.memory(|m| m.focused()).unwrap();
        recovery_frame(&mut studio, &ctx, Some(egui::Key::Tab));
        let dismiss = ctx.memory(|m| m.focused()).unwrap();
        assert_ne!(dismiss, row);
        recovery_frame(&mut studio, &ctx, Some(egui::Key::Enter));
        assert!(!studio.show_sessions);
        assert!(studio.pending_sessions.is_empty());
        assert_eq!(read_session_lock(&live), Some(owner));
        studio.refresh_sessions();
        assert_eq!(studio.pending_sessions.len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_save_as_never_overwrites_the_current_project_or_releases_its_live_lock() {
        let root = profile("recovery-protect-current");
        let target = root.join("Live/Live.rusty");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        let original = bytes_of(&project_named("Live", 1));
        fs::write(&target, &original).unwrap();
        let mut studio = studio_in(&root);
        let live = studio.autosaves_root().join("live");
        let pid = std::os::unix::process::parent_id();
        let owner = lock(pid, process_start_time(pid).unwrap(), "Live", Some(target.clone()));
        write_lock_file(&live, &owner);
        let old_dir = studio.autosaves_root().join("interrupted");
        let old = lock(u32::MAX, 1, "Sketch", None);
        write_lock_file(&old_dir, &old);
        let backup = bytes_of(&project_named("Sketch", 3));
        let path = write_autosave(&old_dir, &backup, 100, 5).unwrap();
        let sessions = scan_sessions(&studio.autosaves_root());
        studio.open_session_read_only(sessions.iter().find(|s| s.live).unwrap());
        assert_eq!(studio.project_path.as_ref(), Some(&target));
        assert!(studio.read_only.is_some());
        let interrupted = sessions.iter().find(|s| !s.live).unwrap();
        studio.recover_session_to(interrupted, &root.join("Live.rusty"));
        studio.wait_for_save();
        assert_eq!(fs::read(&target).unwrap(), original, "the current live file changed");
        assert_eq!(read_session_lock(&live), Some(owner));
        assert_eq!(read_session_lock(&old_dir), Some(old));
        assert_eq!(fs::read(&path).unwrap(), backup);
        assert!(studio.error.as_deref().is_some_and(|e| e.contains("new project folder")));
        assert!(studio.read_only.is_some());
        assert_eq!(studio.project.name, "Live");
        // A writable project supplied at startup must also be protected.
        studio.read_only = None;
        assert!(!studio.recover_session_to(interrupted, &target));
        assert_eq!(studio.project_path.as_ref(), Some(&target));
        assert_eq!(fs::read(&target).unwrap(), original);
        assert!(studio.recover_session_to(interrupted, &root.join("Safe.rusty")));
        studio.wait_for_save();
        assert_eq!(studio.project.name, "Sketch");
        assert!(root.join("Safe/Safe.rusty").is_file());
        assert_eq!(fs::read(target).unwrap(), original);
        assert_eq!(fs::read(path).unwrap(), backup);
        fs::remove_dir_all(root).unwrap();
    }

    fn future_session(root: &Path) -> (Studio, StaleSession, Vec<u8>) {
        let studio = studio_in(root);
        let mut data: serde_json::Value = serde_json::from_slice(&bytes_of(&project_named("Future", 1))).unwrap();
        data["schema_version"] = 99.into();
        data["future_field"] = "preserve".into();
        let bytes = serde_json::to_vec(&data).unwrap();
        let target = root.join("Future.rusty");
        fs::write(&target, &bytes).unwrap();
        let dir = studio.autosaves_root().join("foreign");
        write_lock_file(&dir, &lock(u32::MAX, 1, "Future", Some(target)));
        write_autosave(&dir, &bytes, 200, 5).unwrap();
        let session = scan_sessions(&studio.autosaves_root()).pop().unwrap();
        (studio, session, bytes)
    }

    #[test]
    fn recovery_newer_saved_project_opens_read_only_without_losing_the_live_lock() {
        let root = profile("future-owner");
        let (mut studio, mut session, bytes) = future_session(&root);
        let parent = std::os::unix::process::parent_id();
        session.lock.pid = parent;
        session.lock.start_time = process_start_time(parent).unwrap();
        session.live = true;
        write_lock_file(&session.dir, &session.lock);
        assert!(studio.open_session_read_only(&session), "viewing must close the modal");
        assert!(studio.read_only.as_deref().unwrap().contains("newer Rusty"));
        assert_eq!(fs::read(session.lock.path.as_ref().unwrap()).unwrap(), bytes);
        assert_eq!(read_session_lock(&session.dir).as_ref(), Some(&session.lock));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_newer_backup_can_be_viewed_without_saving_or_forgetting_it() {
        let root = profile("future-backup");
        let (mut studio, session, bytes) = future_session(&root);
        assert!(session.can_recover() && !session.can_save_as());
        assert!(session.recovery_detail(300).1.contains("read-only"));
        assert!(studio.recover_session_to(&session, &root.join("Other.rusty")));
        assert!(studio.save_job.is_none());
        assert!(!root.join("Other/Other.rusty").exists());
        assert_eq!(studio.project.name, "Future");
        assert!(studio.read_only.as_deref().unwrap().contains("newer Rusty"));
        assert_eq!(read_session_lock(&session.dir).as_ref(), Some(&session.lock));
        assert_eq!(fs::read(&session.newest.as_ref().unwrap().path).unwrap(), bytes);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_stale_lock_is_recoverable_and_a_live_one_is_not() {
        let root = profile("locks");
        let own_start = process_start_time(std::process::id()).expect("/proc is available");
        let parent = std::os::unix::process::parent_id();
        let parent_start = process_start_time(parent).expect("parent runs");

        // Stale: the PID exists (it is ours) but with a different start time,
        // which is what a recycled PID looks like. Autosave holds 2 tracks.
        let stale = root.join("stale-song");
        write_lock_file(&stale, &lock(std::process::id(), own_start + 1, "Stale song", None));
        write_autosave(&stale, &bytes_of(&project_named("Stale song", 2)), 7_000, 5).unwrap();
        // Live: another running process with the matching start time.
        let live = root.join("live-song");
        write_lock_file(&live, &lock(parent, parent_start, "Live song", None));
        write_autosave(&live, &bytes_of(&project_named("Live song", 1)), 7_000, 5).unwrap();
        // Not locks: a folder without one and one with a garbage lock file.
        fs::create_dir_all(root.join("no-lock")).unwrap();
        fs::create_dir_all(root.join("garbage")).unwrap();
        fs::write(root.join("garbage/session.lock"), b"not json").unwrap();

        let sessions = scan_sessions(&root);
        assert_eq!(sessions.len(), 2, "{sessions:?}");
        let stale_session = sessions.iter().find(|s| s.dir == stale).unwrap();
        let live_session = sessions.iter().find(|s| s.dir == live).unwrap();
        assert!(!stale_session.live && stale_session.can_recover());
        assert!(live_session.live && !live_session.can_recover() && !live_session.can_save_as());

        // Recovering the stale session restores its autosave and releases
        // only its own stale lock; the autosave stays on disk.
        let mut studio = Studio::with_sample_rate(48_000);
        studio.recover_session(stale_session);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.project.name, "Stale song");
        assert_eq!(studio.project.tracks.len(), 2);
        assert!(!stale.join("session.lock").exists());
        assert!(stale.join("autosave-7000.rusty").is_file());
        // A live owner's lock is never removed on its behalf.
        studio.release_stale_lock(live_session);
        assert!(live.join("session.lock").is_file());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_window_writes_its_own_lock_and_a_clean_exit_releases_it() {
        let root = profile("own-lock");
        let mut studio = studio_in(&root);
        studio.project.name = "Mine".into();
        studio.write_own_lock();
        let dir = studio.autosave_dir();
        assert!(dir.join("session.lock").is_file());
        // Our own live lock is not offered back to us at startup.
        assert!(scan_sessions(&studio.autosaves_root()).is_empty());
        // Renaming the project moves the lock instead of leaving a stale one.
        studio.project.name = "Renamed".into();
        studio.write_own_lock();
        assert!(!dir.join("session.lock").exists());
        assert!(studio.autosave_dir().join("session.lock").is_file());
        studio.release_own_lock();
        assert!(!studio.autosave_dir().join("session.lock").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_crash_leaves_a_lock_that_the_next_start_offers_for_recovery() {
        let root = profile("crash-restart");
        let mut crashed = studio_in(&root);
        crashed.project = project_named("Crash song", 2);
        crashed.write_own_lock();
        let autosave = write_autosave(&crashed.autosave_dir(), &bytes_of(&crashed.project), unix_now(), 5).unwrap();
        // The process dies: no release. Its recorded start time no longer
        // matches any running process, as after a reboot or PID reuse.
        let lock_path = crashed.autosave_dir().join("session.lock");
        let mut recorded = read_session_lock(&crashed.autosave_dir()).unwrap();
        recorded.start_time += 1;
        fs::write(&lock_path, serde_json::to_vec(&recorded.to_json()).unwrap()).unwrap();

        let mut next = studio_in(&root);
        next.refresh_sessions();
        assert!(next.show_sessions);
        assert_eq!(next.pending_sessions.len(), 1);
        assert_eq!(next.pending_sessions[0].newest.as_ref().unwrap().path, autosave);
        let session = next.pending_sessions[0].clone();
        next.recover_session(&session);
        assert_eq!(next.project.tracks.len(), 2);
        assert!(autosave.is_file());
        fs::remove_dir_all(root).unwrap();
    }

    // ---- rotation and recover-newer ----------------------------------------

    #[test]
    fn rotation_keeps_the_newest_complete_autosaves_and_every_damaged_file() {
        let dir = profile("rotation");
        let valid = bytes_of(&project_named("Rot", 1));
        let damaged_old = dir.join("autosave-100.rusty");
        fs::write(&damaged_old, b"{ broken").unwrap();
        let foreign = dir.join("notes.txt");
        fs::write(&foreign, b"mine").unwrap();
        for second in 0..6u64 {
            write_autosave(&dir, &valid, 1_000 + second, 3).unwrap();
        }
        // A damaged newest file neither counts toward keep nor pushes a
        // complete one out.
        let damaged_new = dir.join("autosave-9000.rusty");
        fs::write(&damaged_new, b"{ broken").unwrap();
        rotate_autosaves_protecting(&dir, 3, None);
        let valid_written: Vec<u64> = list_autosaves(&dir)
            .iter()
            .filter(|e| e.preview.is_some())
            .map(|e| e.written)
            .collect();
        assert_eq!(valid_written, [1005, 1004, 1003]);
        assert!(damaged_old.is_file() && damaged_new.is_file() && foreign.is_file());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn recover_marks_autosaves_newer_than_the_saved_file() {
        let entry = |written| AutosaveEntry { path: PathBuf::new(), written, bytes: 0, preview: None };
        assert!(autosave_is_newer_than_saved(&entry(2_000), Some(1_000)));
        assert!(!autosave_is_newer_than_saved(&entry(1_000), Some(1_000)));
        assert!(!autosave_is_newer_than_saved(&entry(500), Some(1_000)));
        assert!(!autosave_is_newer_than_saved(&entry(2_000), None), "never saved: nothing to compare");
    }

    // ---- templates -----------------------------------------------------------

    #[test]
    fn a_template_round_trips_with_its_own_media_and_its_own_ids() {
        let root = profile("template");
        let source = root.join("Samples");
        fs::create_dir_all(&source).unwrap();
        let sample = source.join("kick.wav");
        fs::write(&sample, b"kick bytes").unwrap();
        let mut studio = studio_in(&root);
        studio.project = project_named("My Beat", 0);
        let mut audio = Track::new(1, "Drums", TrackKind::Audio);
        audio.clips.push(audio_clip(2, sample.clone()));
        let mut bus = Track::new(3, "Bus", TrackKind::Group);
        let mut member = Track::new(4, "Member", TrackKind::Audio);
        member.group_id = Some(bus.id);
        bus.volume = 0.8;
        studio.project.tracks.extend([audio, bus, member]);
        studio.history = ProjectHistory::new(&studio.project);

        let template = studio.save_as_template("My Beat!").unwrap();
        assert_eq!(template.slug, "My-Beat");
        let dir = template.project.parent().unwrap().to_path_buf();
        assert_eq!(fs::read(dir.join("media/kick.wav")).unwrap(), b"kick bytes");
        assert_eq!(fs::read(&sample).unwrap(), b"kick bytes", "the original sample stays");
        let template_bytes = fs::read(&template.project).unwrap();

        // Saving the same name again is refused and changes nothing.
        let error = studio.save_as_template("My Beat").unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(fs::read(&template.project).unwrap(), template_bytes);
        assert!(studio.save_as_template("!!!").is_err(), "an unusable name");
        assert_eq!(list_templates(studio.templates_root.as_ref().unwrap()).len(), 1);

        // New from template, after the original sample is gone.
        fs::remove_file(&sample).unwrap();
        let before_max = studio.project.next_object_id().unwrap();
        studio.project = project_named("Other", 1);
        studio.instantiate_template(&template).unwrap();
        assert!(studio.project_path.is_none() && studio.dirty);
        assert_eq!(studio.project.tracks.len(), 3);
        assert!(
            studio.project.tracks.iter().all(|t| t.id >= before_max),
            "every track id moved past the template's id space"
        );
        let group = studio.project.tracks.iter().find(|t| t.kind == TrackKind::Group).unwrap().id;
        let member = studio.project.tracks.iter().find(|t| t.name == "Member").unwrap();
        assert_eq!(member.group_id, Some(group), "references moved with their targets");
        let ClipKind::Audio(clip) = &studio.project.tracks[0].clips[0].kind else { panic!() };
        assert_eq!(fs::read(&clip.source).unwrap(), b"kick bytes");
        assert!(clip.source.starts_with(studio.template_instance.as_ref().unwrap()));
        assert_eq!(fs::read(&template.project).unwrap(), template_bytes, "template untouched");

        // A second project from the same template is independent.
        let first_instance = studio.template_instance.clone().unwrap();
        studio.instantiate_template(&template).unwrap();
        assert_ne!(studio.template_instance.as_ref().unwrap(), &first_instance);
        assert!(!first_instance.exists(), "the replaced instance's copies are discarded");
        assert_eq!(fs::read(dir.join("media/kick.wav")).unwrap(), b"kick bytes");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_template_shows_sampler_repairs_alongside_media_errors() {
        let root = profile("template-sampler-repair");
        let mut studio = studio_in(&root);
        let mut project = project_named("Repair kit", 1);
        project.tracks[0].name = "Keys".into();
        let sample = root.join("broken.wav");
        fs::write(&sample, b"invalid audio").unwrap();
        let mut audio = Track::new(2, "Audio", TrackKind::Audio);
        audio.clips.push(audio_clip(3, sample.clone()));
        project.tracks.push(audio);

        let template = TemplateEntry {
            slug: "Repair-kit".into(),
            name: "Repair kit".into(),
            project: root.join("Templates/Repair-kit/Repair-kit.rusty"),
        };
        fs::create_dir_all(template.project.parent().unwrap()).unwrap();
        let template_bytes = bytes_with_invalid_zone(project);
        fs::write(&template.project, &template_bytes).unwrap();

        studio.instantiate_template(&template).unwrap();
        assert!(studio.project_path.is_none() && studio.dirty);
        let sampler = studio.project.tracks[0]
            .instrument.as_ref().unwrap()
            .sampler.as_ref().unwrap();
        assert!(sampler.zones.is_empty());
        let message = studio.error.as_deref().unwrap();
        assert!(message.contains("audio file(s) unavailable"), "{message}");
        assert!(message.contains("Keys") && message.contains("key range 80..=72"), "{message}");

        let instance = studio.template_instance.clone();
        fs::remove_file(sample).unwrap();
        let error = studio.instantiate_template(&template).unwrap_err();
        assert!(error.contains("Template media is missing:"), "{error}");
        assert_eq!(studio.template_instance, instance);
        assert_eq!(fs::read(&template.project).unwrap(), template_bytes);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_project_replacement_preserves_current_persistence_identity() {
        let root = profile("install-failure");
        let mut studio = studio_in(&root);
        studio.project = project_named("Saved Song", 1);
        studio.history = ProjectHistory::new(&studio.project);
        studio.project_path = Some(root.join("Saved Song.rusty"));
        studio.template_instance = Some(root.join("Templates/.instances/current"));
        fs::create_dir_all(studio.template_instance.as_ref().unwrap()).unwrap();
        studio.media_transport = Some((48_000, Arc::new(MediaTransport::new(48_000))));
        let permits: Vec<_> = (0..STUDIO_MEDIA_OWNERSHIP_LIMIT)
            .filter_map(|_| studio.media_ownership.try_acquire())
            .collect();
        assert_eq!(permits.len(), STUDIO_MEDIA_OWNERSHIP_LIMIT);
        let saved_project = studio.project.clone();
        let saved_path = studio.project_path.clone();
        let saved_instance = studio.template_instance.clone();
        let saved_dirty = studio.dirty;
        studio.perform_new_project(NewProjectTarget::Blank);
        assert_eq!(studio.project, saved_project, "failed install replaced the project");
        assert_eq!(studio.project_path, saved_path, "failed install detached the saved path");
        assert_eq!(studio.template_instance, saved_instance);
        assert_eq!(studio.dirty, saved_dirty);
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("audio cleanup is still running")),
            "{:?}",
            studio.error
        );

        let template = TemplateEntry {
            slug: "Install-failure".into(),
            name: "Install failure".into(),
            project: root.join("Templates/Install-failure/Install-failure.rusty"),
        };
        fs::create_dir_all(template.project.parent().unwrap()).unwrap();
        fs::write(&template.project, bytes_of(&studio.project)).unwrap();
        let instances_dir = root.join("Templates/.instances");
        let instance_count = || {
            fs::read_dir(&instances_dir)
                .map(|entries| entries.filter_map(Result::ok).count())
                .unwrap_or(0)
        };
        let before_instances = instance_count();
        let error = studio.instantiate_template(&template).unwrap_err();
        assert!(error.contains("audio cleanup is still running"), "{error}");
        assert_eq!(studio.project, saved_project);
        assert_eq!(studio.project_path, saved_path);
        assert_eq!(studio.template_instance, saved_instance);
        assert_eq!(instance_count(), before_instances, "failed template left its media instance");

        drop(permits);
        studio.perform_new_project(NewProjectTarget::Blank);
        assert!(studio.project_path.is_none(), "successful new project kept the old path");
        assert!(studio.error.is_none(), "{:?}", studio.error);
        drop(studio);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_template_refuses_to_save_when_its_media_is_missing_and_leaves_no_folder() {
        let root = profile("template-missing");
        let mut studio = studio_in(&root);
        studio.project = project_named("Gone", 0);
        let mut track = Track::new(1, "A", TrackKind::Audio);
        track.clips.push(audio_clip(2, root.join("missing.wav")));
        studio.project.tracks.push(track);
        studio.history = ProjectHistory::new(&studio.project);
        let error = studio.save_as_template("Gone").unwrap_err();
        assert!(error.contains("missing"), "{error}");
        assert!(!studio.templates_root.as_ref().unwrap().join("Gone").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_default_template_opens_at_launch_and_never_over_a_command_line_project() {
        let root = profile("default-template");
        let mut studio = studio_in(&root);
        studio.project = project_named("Starter kit", 2);
        studio.history = ProjectHistory::new(&studio.project);
        studio.save_as_template("Starter kit").unwrap();
        studio.set_default_template("Starter-kit");
        assert_eq!(
            AppSettings::load(Some(root.join("config"))).default_template,
            "Starter-kit"
        );
        // A bad stored value is ignored on load.
        fs::write(root.join("config/default-template"), "../../escape\n").unwrap();
        assert_eq!(AppSettings::load(Some(root.join("config"))).default_template, "");
        studio.set_default_template("../escape");
        assert_eq!(studio.settings.default_template, "Starter-kit");

        // Fresh launch: starter project replaced by the template.
        let mut launch = studio_in(&root);
        launch.settings.default_template = "Starter-kit".into();
        launch.project = project_named("Demo", 5);
        launch.open_default_template_if_set();
        assert_eq!(launch.project.tracks.len(), 2);
        assert!(launch.project_path.is_none() && launch.dirty);
        // A named project from the command line wins.
        let mut cli = studio_in(&root);
        cli.settings.default_template = "Starter-kit".into();
        cli.project = project_named("Opened", 4);
        cli.project_path = Some(root.join("Opened.rusty"));
        cli.open_default_template_if_set();
        assert_eq!(cli.project.tracks.len(), 4);
        // A deleted template falls back to the starter and says nothing odd.
        let mut missing = studio_in(&root);
        missing.settings.default_template = "Deleted".into();
        missing.project = project_named("Demo", 5);
        missing.open_default_template_if_set();
        assert_eq!(missing.project.tracks.len(), 5);
        fs::remove_dir_all(root).unwrap();
    }

    // ---- history -----------------------------------------------------------

    #[test]
    fn history_jumps_land_on_the_state_n_stepwise_undos_or_redos_reach() {
        let mut jumped = Studio::with_sample_rate(48_000);
        let mut stepped = Studio::with_sample_rate(48_000);
        for studio in [&mut jumped, &mut stepped] {
            studio.project = project_named("Hist", 1);
            studio.history = ProjectHistory::new(&studio.project);
            for step in 1..=6 {
                studio.project.tracks[0].volume = step as f32 / 10.0;
                if step % 2 == 0 {
                    studio.project.tracks[0].name = format!("Name {step}");
                }
                studio.history.observe(&mut studio.project, EditorSelection::default(), false);
            }
        }
        let rows = jumped.history.rows();
        // Backward: jump to 2 == four stepwise undos.
        jumped.history_jump_to(2);
        for _ in 0..4 {
            stepped.history_step(false);
        }
        assert_eq!(jumped.project, stepped.project);
        assert_eq!(jumped.history.position(), stepped.history.position());
        // Forward: jump to 5 == three stepwise redos.
        jumped.history_jump_to(5);
        for _ in 0..3 {
            stepped.history_step(true);
        }
        assert_eq!(jumped.project, stepped.project);
        // Jumping never relabels or reorders the list the user clicked in.
        assert_eq!(jumped.history.rows(), rows);
        // A new edit after a jump back drops the redo steps, as after Ctrl+Z.
        jumped.history_jump_to(1);
        jumped.project.tracks[0].pan = 0.5;
        jumped.history.observe(&mut jumped.project, EditorSelection::default(), false);
        assert_eq!(jumped.history.rows().len(), 3);
        assert_eq!(jumped.history.rows()[2], "Pan track");
    }

    #[test]
    fn a_foreign_lock_is_never_overwritten_or_deleted_by_this_window() {
        let root = profile("foreign-lock");
        let mut studio = studio_in(&root);
        studio.project = project_named("Shared", 1);
        let dir = studio.autosave_dir();
        let own_start = process_start_time(std::process::id()).unwrap();
        // A crashed session of the same project name left its lock behind.
        let stale = lock(std::process::id(), own_start + 1, "Shared", None);
        write_lock_file(&dir, &stale);
        write_autosave(&dir, &bytes_of(&studio.project), 4_000, 5).unwrap();
        studio.refresh_sessions();
        assert_eq!(studio.pending_sessions.len(), 1);
        // Startup claims and a clean exit leave the offer intact.
        studio.write_own_lock();
        studio.release_own_lock();
        assert_eq!(read_session_lock(&dir).as_ref(), Some(&stale));
        // Recovering removes exactly that lock, and the new lock survives it.
        let session = studio.pending_sessions[0].clone();
        studio.recover_session(&session);
        assert!(lock_is_ours(&dir), "recovery leaves this window's own lock");
        assert!(dir.join("autosave-4000.rusty").is_file());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn opening_a_live_session_read_only_leaves_its_lock_alone() {
        let root = profile("live-readonly");
        let saved = root.join("Live.rusty");
        let bytes = bytes_with_missing_audio_and_invalid_zone(project_named("Live", 1), root.join("missing.wav"));
        fs::write(&saved, &bytes).unwrap();
        let mut studio = studio_in(&root);
        let parent = std::os::unix::process::parent_id();
        let owner = lock(parent, process_start_time(parent).unwrap(), "Live", Some(saved.clone()));
        let mut probe = studio_in(&root);
        probe.project.name = "Live".into();
        probe.project_path = Some(saved.clone());
        let dir = probe.autosave_dir();
        write_lock_file(&dir, &owner);
        let session = StaleSession { dir: dir.clone(), lock: owner.clone(), newest: None, newer_damaged: false, live: true };
        studio.open_session_read_only(&session);
        assert!(studio.error.as_deref().unwrap().contains("key range 80..=72"));
        assert!(studio.error.as_deref().unwrap().contains("unavailable"));
        assert_eq!(studio.missing_media.len(), 1);
        assert!(studio.read_only.is_some(), "{:?}", studio.error);
        studio.start_save(saved.clone());
        assert!(studio.save_job.is_none(), "read-only must disallow overwriting");
        assert_eq!(fs::read(saved).unwrap(), bytes);
        assert_eq!(read_session_lock(&dir).as_ref(), Some(&owner));
        studio.release_own_lock();
        assert_eq!(read_session_lock(&dir).as_ref(), Some(&owner));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn template_media_is_kept_until_a_saved_file_is_shown_independent() {
        let root = profile("instance-keep");
        let sample = root.join("a.wav");
        fs::write(&sample, b"abc").unwrap();
        let mut studio = studio_in(&root);
        studio.project = project_named("T", 0);
        let mut track = Track::new(1, "A", TrackKind::Audio);
        track.clips.push(audio_clip(2, sample));
        studio.project.tracks.push(track);
        studio.history = ProjectHistory::new(&studio.project);
        let template = studio.save_as_template("T").unwrap();
        studio.instantiate_template(&template).unwrap();
        let instance = studio.template_instance.clone().unwrap();
        // No dialog is shown: the first save collects without asking.
        assert!(studio.wants_media_copy(true));
        assert!(
            studio.wants_media_copy(false),
            "later saves collect while the project references the instance"
        );
        // A project path with no readable file proves nothing: the copies stay.
        studio.project_path = Some(root.join("Missing.rusty"));
        studio.discard_template_instance();
        assert!(instance.join("media/a.wav").is_file());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn quitting_or_replacing_an_unsaved_template_project_leaves_no_copy() {
        let root = profile("instance-unsaved");
        let sample = root.join("a.wav");
        fs::write(&sample, b"abc").unwrap();
        let mut studio = studio_in(&root);
        studio.project = project_named("T", 0);
        let mut track = Track::new(1, "A", TrackKind::Audio);
        track.clips.push(audio_clip(2, sample));
        studio.project.tracks.push(track);
        studio.history = ProjectHistory::new(&studio.project);
        let template = studio.save_as_template("T").unwrap();
        for _ in 0..3 {
            studio.instantiate_template(&template).unwrap();
        }
        studio.discard_template_instance();
        let left: Vec<_> = fs::read_dir(root.join("Templates/.instances")).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stale_template_instances_are_swept_but_live_and_foreign_ones_are_not() {
        let root = profile("instance-sweep");
        let instances = root.join("Templates/.instances");
        fs::create_dir_all(&instances).unwrap();
        let mine = std::process::id();
        let parent = std::os::unix::process::parent_id();
        // A pid that cannot be running: above the kernel's pid limit.
        let dead = instances.join("Kit-4294967295-12345");
        let live_self = instances.join(format!("Kit-{mine}-1"));
        let live_parent = instances.join(format!("Kit-{parent}-2"));
        let foreign_name = instances.join("my-notes");
        let not_plain = instances.join("a b-4294967295-3");
        for dir in [&dead, &live_self, &live_parent, &foreign_name, &not_plain] {
            fs::create_dir_all(dir.join("media")).unwrap();
            fs::write(dir.join("media/x.wav"), b"x").unwrap();
        }
        // A dead-pid name that is a link or a file is never followed or removed.
        let target = root.join("precious");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("keep"), b"k").unwrap();
        let link = instances.join("Kit-4294967294-9");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let file = instances.join("Kit-4294967293-9");
        fs::write(&file, b"f").unwrap();

        assert_eq!(sweep_stale_template_instances(&root.join("Templates"), &[]), 1);
        assert!(!dead.exists());
        for kept in [&live_self, &live_parent, &foreign_name, &not_plain] {
            assert!(kept.join("media/x.wav").is_file(), "{kept:?}");
        }
        assert!(target.join("keep").is_file());
        assert!(fs::symlink_metadata(&link).is_ok() && file.is_file());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_template_project_stays_self_contained_through_repeated_saves() {
        let root = profile("template-saves");
        let sample = root.join("a.wav");
        fs::write(&sample, b"abc").unwrap();
        let mut studio = studio_in(&root);
        studio.project = project_named("T", 0);
        let mut track = Track::new(1, "A", TrackKind::Audio);
        track.clips.push(audio_clip(2, sample));
        studio.project.tracks.push(track);
        studio.history = ProjectHistory::new(&studio.project);
        let template = studio.save_as_template("T").unwrap();
        studio.instantiate_template(&template).unwrap();
        let instance = studio.template_instance.clone().unwrap();
        // The fixture is not decodable audio, so loading reported it.
        studio.error = None;

        // First save: collected without a dialog.
        let project_file = root.join("Out/Out.rusty");
        let collect = studio.wants_media_copy(true);
        assert!(collect);
        studio.start_save_with_media(project_file.clone(), collect);
        studio.wait_for_save();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let first = String::from_utf8(fs::read(&project_file).unwrap()).unwrap();
        assert!(!first.contains(".instances"), "{first}");

        // A later plain Save would otherwise rewrite the in-memory instance
        // paths into the file; it must collect again instead.
        studio.project.tracks[0].volume = 0.5;
        studio.history.observe(&mut studio.project, EditorSelection::default(), false);
        let collect = studio.wants_media_copy(false);
        assert!(collect, "the open project still references the instance folder");
        studio.start_save_with_media(project_file.clone(), collect);
        studio.wait_for_save();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let second = String::from_utf8(fs::read(&project_file).unwrap()).unwrap();
        assert!(!second.contains(".instances"), "{second}");
        let saved = daw_core::load_project_bytes(second.as_bytes()).unwrap();
        let ClipKind::Audio(clip) = &saved.project.tracks[0].clips[0].kind else { panic!() };
        assert!(clip.source.is_relative(), "{:?}", clip.source);
        assert_eq!(fs::read(root.join("Out").join(&clip.source)).unwrap(), b"abc");
        assert!(instance.join("media/a.wav").is_file(), "kept while the project is open");
        // Leaving the project (or quitting) removes the copies: the saved
        // file never pointed into them, so no audio is lost.
        studio.discard_template_instance();
        assert!(!instance.exists(), "the saved project leaves no instance copy");
        assert_eq!(fs::read(root.join("Out").join(&clip.source)).unwrap(), b"abc");
        let leftovers: Vec<_> = fs::read_dir(root.join("Templates/.instances")).unwrap().collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rotation_never_deletes_the_file_just_written_even_with_a_skewed_clock() {
        let dir = profile("skew");
        let valid = bytes_of(&project_named("Skew", 1));
        // Five autosaves stamped far in the future (a clock that ran ahead).
        for step in 0..5u64 {
            write_autosave(&dir, &valid, 4_000_000_000 + step, 5).unwrap();
        }
        let fresh = write_autosave(&dir, &valid, 1_000, 5).unwrap();
        assert!(fresh.is_file(), "the fresh autosave survives rotation");
        let complete = list_autosaves(&dir).iter().filter(|e| e.preview.is_some()).count();
        assert_eq!(complete, 5, "keep is still honoured");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn discarding_a_dead_session_stops_the_offer_but_keeps_its_autosaves() {
        let root = profile("discard");
        let mut studio = studio_in(&root);
        studio.project = project_named("Gone", 1);
        let dir = studio.autosave_dir();
        let own_start = process_start_time(std::process::id()).unwrap();
        write_lock_file(&dir, &lock(std::process::id(), own_start + 1, "Gone", None));
        write_autosave(&dir, &bytes_of(&studio.project), 3_000, 5).unwrap();
        studio.refresh_sessions();
        assert_eq!(studio.pending_sessions.len(), 1);
        let session = studio.pending_sessions[0].clone();
        studio.release_stale_lock(&session);
        assert!(lock_is_ours(&dir), "this window now owns the folder");
        assert!(dir.join("autosave-3000.rusty").is_file());
        studio.release_own_lock();
        assert!(scan_sessions(&studio.autosaves_root()).is_empty(), "no offer next launch");
        // File > Recover still lists the autosave.
        assert_eq!(list_autosaves(&dir).len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn non_ascii_template_names_get_a_clear_message() {
        let root = profile("non-ascii");
        let mut studio = studio_in(&root);
        studio.project = project_named("Ünï", 0);
        studio.history = ProjectHistory::new(&studio.project);
        let error = studio.save_as_template("Бит").unwrap_err();
        assert!(error.contains("A-Z"), "{error}");
        let error = studio.save_as_template("!!!").unwrap_err();
        assert!(error.contains("at least one letter or digit"), "{error}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn drawing_the_settings_page_does_not_rescan_templates_every_frame() {
        let root = profile("settings-scan");
        let mut studio = studio_in(&root);
        studio.settings.open = true;
        studio.settings.section = SettingsSection::General;
        let ctx = eg_test_context();
        for _ in 0..30 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| studio.settings_window(ctx));
        }
        assert_eq!(studio.template_scans, 1, "one scan for 30 frames");
        // Closing and reopening scans once more.
        studio.settings.open = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| studio.settings_window(ctx));
        studio.settings.open = true;
        for _ in 0..5 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| studio.settings_window(ctx));
        }
        assert_eq!(studio.template_scans, 2);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_next_start_keeps_template_audio_of_a_take_cut_short_by_quitting() {
        let root = profile("sweep-exit-autosave");
        let mut studio = studio_in(&root);
        let instances = root.join("Templates/.instances");
        // Owners that no longer run, as after quitting.
        let used = instances.join("Used-4294967295-1");
        let unused = instances.join("Unused-4294967295-2");
        for folder in [&used, &unused] {
            fs::create_dir_all(folder.join("media")).unwrap();
        }
        let sample = used.join("media/a.wav");
        fs::write(&sample, b"abc").unwrap();
        studio.project = project_named("Quit mid take", 0);
        let mut track = Track::new(1, "A", TrackKind::Audio);
        track.clips.push(audio_clip(2, sample.clone()));
        studio.project.tracks.push(track);
        studio.template_instance = Some(used.clone());
        studio.dirty = true;
        studio.write_own_lock();

        studio.close_session(true);
        assert!(sample.exists());
        // The next start offers this session once the process is gone.
        let dir = studio.autosave_dir();
        assert!(lock_is_ours(&dir), "nothing would offer the take");
        let sessions = scan_sessions(&studio.autosaves_root());
        assert!(sessions.is_empty(), "our own live session is not offered to us");
        let mut lock = read_session_lock(&dir).unwrap();
        lock.pid = u32::MAX;
        fs::write(dir.join("session.lock"), lock.to_json().to_string()).unwrap();
        let sessions = scan_sessions(&studio.autosaves_root());
        assert_eq!(sessions.len(), 1);
        assert!(sessions[0].newest.is_some());

        // Without a take, or once dismissed, no lock is left.
        fs::remove_file(dir.join("session.lock")).unwrap();
        studio.write_own_lock();
        studio.close_session(false);
        assert!(!dir.join("session.lock").exists());
        drop(studio);

        let next = studio_in(&root);
        next.sweep_template_instances();
        assert!(sample.exists(), "the autosave still plays this file");
        assert!(!unused.exists());
        // Once its last autosave is gone the folder goes too.
        fs::remove_dir_all(next.autosaves_root()).unwrap();
        next.sweep_template_instances();
        assert!(!used.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_sweep_keeps_media_a_pending_recovery_still_needs() {
        let root = profile("sweep-recovery");
        let sample = root.join("a.wav");
        fs::write(&sample, b"abc").unwrap();
        let mut studio = studio_in(&root);
        studio.project = project_named("R", 0);
        let mut track = Track::new(1, "A", TrackKind::Audio);
        track.clips.push(audio_clip(2, sample));
        studio.project.tracks.push(track);
        studio.history = ProjectHistory::new(&studio.project);
        let template = studio.save_as_template("R").unwrap();
        studio.instantiate_template(&template).unwrap();
        let instance = studio.template_instance.clone().unwrap();
        let unreferenced = root.join("Templates/.instances/Other-4294967295-1");
        fs::create_dir_all(unreferenced.join("media")).unwrap();
        // The window crashed: its autosave names the instance media.
        let autosave = write_autosave(&studio.autosave_dir(), &bytes_of(&studio.project), 5_000, 5).unwrap();
        // Rename the instance to a dead owner, as after the crash.
        let dead = instance.with_file_name("R-4294967295-77");
        fs::rename(&instance, &dead).unwrap();
        let mut project = studio.project.clone();
        crate::project_media::replace_project_reference(
            &mut project,
            &instance.join("media/a.wav"),
            &dead.join("media/a.wav"),
        );
        let recovered = write_autosave(
            &studio.autosave_dir(),
            &bytes_of(&project),
            5_001,
            5,
        )
        .unwrap();
        let keep = project_file_media(&recovered);
        assert!(keep.iter().all(|p| p.starts_with(&dead)), "{keep:?}");
        assert_eq!(sweep_stale_template_instances(&root.join("Templates"), &keep), 1);
        assert!(dead.join("media/a.wav").is_file(), "needed by the recovery");
        assert!(!unreferenced.exists(), "an unreferenced dead folder is swept");
        // Recovering loads the project with its media present.
        let mut next = studio_in(&root);
        next.recover_from(recovered);
        // The fixture is not decodable audio, so only "unavailable" may be said.
        assert!(
            next.error.as_deref().is_none_or(|e| e.contains("unavailable")),
            "{:?}",
            next.error
        );
        let ClipKind::Audio(clip) = &next.project.tracks[0].clips[0].kind else { panic!() };
        assert_eq!(fs::read(&clip.source).unwrap(), b"abc", "the media is still there");
        // Saving it collects instead of asking, so the sweep can never orphan it.
        assert!(next.wants_media_copy(true));
        assert!(next.wants_media_copy(false));
        let _ = autosave;
        // Once the autosave is no longer pending, the folder is swept.
        assert_eq!(sweep_stale_template_instances(&root.join("Templates"), &[]), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn replacing_a_template_project_while_a_save_runs_defers_the_cleanup() {
        let root = profile("defer");
        let sample = root.join("a.wav");
        fs::write(&sample, b"abc").unwrap();
        let mut studio = studio_in(&root);
        studio.project = project_named("D", 0);
        let mut track = Track::new(1, "A", TrackKind::Audio);
        track.clips.push(audio_clip(2, sample));
        studio.project.tracks.push(track);
        studio.history = ProjectHistory::new(&studio.project);
        let template = studio.save_as_template("D").unwrap();
        studio.instantiate_template(&template).unwrap();
        let instance = studio.template_instance.clone().unwrap();
        // A save is running: install another project now.
        let (_tx, rx) = autosave_mpsc::channel();
        studio.save_job = Some(SaveJob {
            path: root.join("D.rusty"),
            revision: 0,
            started: Instant::now(),
            rx,
        });
        studio.discard_template_instance();
        assert!(instance.join("media/a.wav").is_file(), "not deleted mid-save");
        assert_eq!(studio.deferred_instance_cleanup.len(), 1);
        studio.save_job = None;
        studio.flush_deferred_instance_cleanup();
        assert!(!instance.exists(), "removed once the save is over");
        fs::remove_dir_all(root).unwrap();
    }
}
