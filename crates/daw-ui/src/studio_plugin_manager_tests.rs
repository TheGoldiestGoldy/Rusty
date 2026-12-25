// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn only_bundles_in_plugin_folders_or_allowed_by_the_user_may_start() {
    let root = std::env::temp_dir().join(format!("rusty-plugin-trust-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let folder = root.join("clap");
    let downloads = root.join("downloads");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(&downloads).unwrap();
    for path in [
        folder.join("Good.clap"),
        downloads.join("Song.clap"),
        downloads.join("Linked.clap"),
    ] {
        fs::write(path, b"fixture").unwrap();
    }
    // An installed link is the user's own choice; a link elsewhere that
    // points into the folder still names an installed bundle.
    std::os::unix::fs::symlink(downloads.join("Linked.clap"), folder.join("Linked.clap")).unwrap();
    std::os::unix::fs::symlink(folder.join("Good.clap"), downloads.join("Alias.clap")).unwrap();
    let song = downloads.join("Song.clap");
    let mut manager = PluginManager::load_for(Some(&root), None);
    manager.set_folders([folder.clone(), PathBuf::from("relative")]);
    for path in [
        folder.join("Good.clap"),
        folder.join("Linked.clap"),
        downloads.join("Alias.clap"),
    ] {
        assert_eq!(manager.blocked_reason(&path), None, "{}", path.display());
    }
    for path in [
        song.clone(),
        folder.join("../downloads/Song.clap"),
        folder.join("../downloads/Missing.clap"),
        PathBuf::from("relative/Song.clap"),
        root.join("clap-extra/Song.clap"),
    ] {
        assert_eq!(
            manager.blocked_reason(&path),
            Some(PLUGIN_NOT_ALLOWED),
            "{}",
            path.display()
        );
    }
    manager.set_allowed(&song, true);
    assert_eq!(manager.blocked_reason(&song), None);
    manager.save_allowed(Some(&root)).unwrap();
    let mut restored = PluginManager::load_for(Some(&root), None);
    restored.set_folders([folder]);
    assert_eq!(restored.blocked_reason(&song), None);
    restored.set_allowed(&song, false);
    assert_eq!(restored.blocked_reason(&song), Some(PLUGIN_NOT_ALLOWED));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn opening_a_project_does_not_start_a_plugin_from_outside_the_plugin_folders() {
    let root = std::env::temp_dir().join(format!("rusty-project-trust-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let bundle = root.join("Payload.clap");
    fs::write(&bundle, b"fixture").unwrap();
    let mut project = Project::new("shared song", Tempo::from_bpm(120.0).unwrap());
    let mut track = Track::new(1, "Audio", TrackKind::Audio);
    track
        .live_inserts
        .push(super::plugin_param_tests::fixture_insert(bundle.clone()));
    project.tracks.push(track);
    let path = root.join("song.rusty");
    fs::write(&path, serde_json::to_vec(&project).unwrap()).unwrap();

    let mut studio = Studio::with_sample_rate(48_000);
    studio.settings.config_dir = None;
    studio.refresh_trusted_plugin_folders();
    assert!(studio.load_project_path(path), "{:?}", studio.error);
    let notice = studio.error.clone().unwrap();
    assert!(notice.contains("Payload"), "{notice}");
    studio
        .compiled_graph_with_plugins(PluginGraphMode::Realtime, false)
        .unwrap();
    assert!(studio.live_plugin_runtimes.is_empty());
    assert!(
        studio.live_plugin_errors.is_empty(),
        "the worker must not have been tried"
    );
    studio
        .compiled_graph_with_plugins(PluginGraphMode::Offline, false)
        .unwrap();
    assert!(
        studio.live_plugin_runtimes.is_empty(),
        "nor an export worker"
    );

    // A preset's plug-in is listed too, so it can be allowed.
    let preset = root.join("Preset.clap");
    fs::write(&preset, b"fixture").unwrap();
    assert!(studio.refuse_unallowed_plugin(&preset).is_some());
    assert!(
        studio
            .plugin_manager_bundles()
            .contains_key(&PluginManager::key(&preset))
    );

    // Allowing it reaches the worker, which rejects this fixture.
    studio.allow_plugin_bundle(&bundle, true);
    studio
        .compiled_graph_with_plugins(PluginGraphMode::Realtime, false)
        .unwrap();
    assert!(!studio.live_plugin_errors.is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn disposable_profile_defaults_hide_the_exact_identity_and_show_restores_it() {
    // The child reruns this exact test with a disposable HOME (itself a
    // symlink, so identities exercise the alias case), so no assertion
    // depends on the real profile and the real separate bundle is never
    // loaded: the fixtures are empty files.
    const CHILD: &str = "RUSTY_UX18_03_PROFILE";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = PathBuf::from(root);
        let home = root.join("home");
        let config = root.join("config");
        let separate = home.join(".clap/Autonatural.clap");
        let similar = home.join(".clap/Autonatural Companion.clap");
        let other = home.join(".vst3/Room.vst3");
        let open = |config: &Path| {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.sample_roots.clear();
            studio.settings.config_dir = Some(config.to_owned());
            // A fresh process reads the policy from this profile.
            studio.plugin_manager = PluginManager::load_for(Some(config), Some(&home));
            studio.refresh_library();
            studio
        };
        let visible = |studio: &Studio| studio.visible_plugin_paths().cloned().collect::<Vec<_>>();
        let mut studio = open(&config);
        // A fresh profile discovers all three, but normal discovery
        // leaves out exactly the separate identity.
        for path in [&separate, &similar, &other] {
            assert!(
                studio.plugin_catalog.paths().contains(path),
                "scan keeps {}",
                path.display()
            );
        }
        assert!(!visible(&studio).contains(&separate));
        assert!(visible(&studio).contains(&similar), "no name matching");
        assert!(visible(&studio).contains(&other));
        studio.refresh_library();
        assert!(
            !visible(&studio).contains(&separate),
            "rescan keeps the split"
        );
        // With the separate bundle absent nothing else disappears and the
        // manager lists no phantom row for it.
        fs::remove_file(&separate).unwrap();
        studio.refresh_library();
        assert!(!studio.plugin_catalog.paths().contains(&separate));
        assert!(visible(&studio).contains(&similar));
        assert!(visible(&studio).contains(&other));
        assert!(
            !studio
                .plugin_manager_bundles()
                .values()
                .any(|path| path == &separate),
            "an uninstalled bundle is never shown as installed"
        );
        // Installed later in the same run, it is excluded again after a
        // rescan even though HOME is an alias.
        fs::write(&separate, b"fixture").unwrap();
        studio.refresh_library();
        assert!(
            !visible(&studio).contains(&separate),
            "late install stays excluded"
        );
        // Show then Hide persist across a restart.
        let identity = studio.plugin_catalog.identity(&separate).to_owned();
        studio.plugin_manager.set_hidden(&identity, false);
        studio.save_plugin_visibility();
        let mut restarted = open(&config);
        assert!(
            visible(&restarted).contains(&separate),
            "Show survives a restart"
        );
        let identity = restarted.plugin_catalog.identity(&separate).to_owned();
        restarted.plugin_manager.set_hidden(&identity, true);
        restarted.save_plugin_visibility();
        let hidden_again = open(&config);
        assert!(
            !visible(&hidden_again).contains(&separate),
            "Hide survives a restart"
        );
        assert!(visible(&hidden_again).contains(&similar));
        return;
    }
    let root = std::env::temp_dir().join(format!("rusty-ux18-03-profile-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let real_home = root.join("real-home");
    fs::create_dir_all(real_home.join(".clap")).unwrap();
    fs::create_dir_all(real_home.join(".vst3")).unwrap();
    for name in ["Autonatural.clap", "Autonatural Companion.clap"] {
        fs::write(real_home.join(".clap").join(name), b"fixture").unwrap();
    }
    fs::write(real_home.join(".vst3").join("Room.vst3"), b"fixture").unwrap();
    std::os::unix::fs::symlink(&real_home, root.join("home")).unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "--nocapture",
            &own_test(
                module_path!(),
                "disposable_profile_defaults_hide_the_exact_identity_and_show_restores_it",
            ),
        ])
        .env(CHILD, &root)
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("xdg-config"))
        .env("XDG_CACHE_HOME", root.join("xdg-cache"))
        .env("XDG_DATA_HOME", root.join("xdg-data"))
        .env_remove("CLAP_PATH")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn default_visibility_is_the_exact_separate_identity_not_a_name_match() {
    let home = Path::new("/home/someone");
    let mut manager = PluginManager {
        separate_identity: Some(separate_bundle_identity(home)),
        ..Default::default()
    };
    let separate = home.join(".clap/Autonatural.clap");
    assert!(!manager.visible(&separate));
    assert!(manager.visible(&home.join(".clap/Autonatural Companion.clap")));
    assert!(manager.visible(&home.join(".clap/Room.vst3")));
    manager.set_hidden(&separate, false);
    assert!(manager.visible(&separate), "Show is reversible");
    manager.set_hidden(&separate, true);
    assert!(!manager.visible(&separate));
}

#[test]
fn no_home_keeps_plugin_paths_absolute_and_excludes_nothing() {
    use std::ffi::OsStr;
    // Unset, empty and relative HOME values are not a home.
    assert_eq!(home_path(None), None);
    assert_eq!(home_path(Some(OsStr::new(""))), None);
    assert_eq!(home_path(Some(OsStr::new("relative/home"))), None);
    assert_eq!(
        home_path(Some(OsStr::new("/home/someone"))),
        Some(PathBuf::from("/home/someone"))
    );
    // The standard folders are skipped, while CLAP_PATH still scans and
    // no root ever becomes relative to the current directory.
    let roots = plugin_scan_roots_from(None, Some("/private/clap".into()), &[]);
    assert!(
        roots.iter().all(|root| root.path.is_absolute()),
        "{roots:?}"
    );
    assert!(
        roots
            .iter()
            .any(|root| root.path == Path::new("/private/clap"))
    );
    // No default exclusion is invented from the current directory.
    let manager = PluginManager::load_for(None, None);
    assert!(manager.visible(Path::new("/private/clap/Anything.clap")));
}

#[test]
fn hiding_keeps_the_rollback_policy_readable_and_is_reversible() {
    let root = std::env::temp_dir().join(format!(
        "rusty-plugin-visibility-prefs-{}",
        std::process::id()
    ));
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let disabled = root.join("Old.vst3");
    let crashed = root.join("Old.clap");
    // What the installed predecessor wrote: exactly [disabled, blocked].
    let pair = serde_json::to_vec_pretty(&(
        [disabled.clone()].into_iter().collect::<DisabledBundles>(),
        [(crashed.clone(), "worker exited".to_owned())]
            .into_iter()
            .collect::<BlockedBundles>(),
    ))
    .unwrap();
    fs::write(root.join(PLUGIN_POLICY_PREF), &pair).unwrap();
    let mut manager = PluginManager::load_for(Some(&root), Some(&home));
    let separate = home.join(".clap/Autonatural.clap");
    assert!(!manager.visible(&separate), "excluded by default");
    manager.set_hidden(&separate, false);
    manager.save_visibility(Some(&root)).unwrap();
    // A rollback to the previous build still reads its own pair.
    let text = fs::read_to_string(root.join(PLUGIN_POLICY_PREF)).unwrap();
    let (rollback_disabled, rollback_blocked) =
        serde_json::from_str::<(DisabledBundles, BlockedBundles)>(&text).unwrap();
    assert_eq!(
        rollback_disabled,
        [disabled].into_iter().collect::<DisabledBundles>()
    );
    assert_eq!(
        rollback_blocked.get(&crashed).map(String::as_str),
        Some("worker exited")
    );
    // Show and Hide both persist.
    let mut restored = PluginManager::load_for(Some(&root), Some(&home));
    assert!(restored.visible(&separate));
    restored.set_hidden(&separate, true);
    restored.save_visibility(Some(&root)).unwrap();
    assert!(!PluginManager::load_for(Some(&root), Some(&home)).visible(&separate));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn hiding_a_bundle_keeps_its_neighbours_and_its_saved_projects() {
    let root = std::env::temp_dir().join(format!("rusty-plugin-visibility-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let separate = root.join("Autonatural.clap");
    let similar_name = root.join("Autonatural Companion.clap");
    let unrelated = root.join("Room.vst3");
    for path in [&separate, &similar_name, &unrelated] {
        fs::write(path, b"fixture").unwrap();
    }
    let mut studio = Studio::with_sample_rate(48_000);
    studio.install_plugin_scan(vec![
        separate.clone(),
        similar_name.clone(),
        unrelated.clone(),
    ]);
    let identity = studio.plugin_catalog.identity(&separate).to_owned();
    studio.plugin_manager.set_hidden(&identity, true);
    // Exclusion is the exact bundle identity, never a name substring.
    assert_eq!(
        studio.visible_plugin_paths().cloned().collect::<Vec<_>>(),
        [similar_name.clone(), unrelated.clone()]
    );
    // A project that already uses the hidden bundle still opens and
    // keeps its insert, so older sessions are not broken.
    let mut track = Track::new(1, "Vocal", TrackKind::Audio);
    track.live_inserts.push(ClapLiveInsert {
        uid: 1,
        bundle: separate.clone(),
        class_id: "org.example.separate".into(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: None,
    });
    studio.project.tracks = vec![track];
    let path = root.join("song.rusty");
    fs::write(
        &path,
        daw_core::project_to_json(&studio.project, false).unwrap(),
    )
    .unwrap();
    let mut reopened = Studio::with_sample_rate(48_000);
    reopened.plugin_manager.set_hidden(&identity, true);
    assert!(reopened.load_project_path(path), "{:?}", reopened.error);
    assert_eq!(reopened.project.tracks[0].live_inserts.len(), 1);
    assert_eq!(reopened.project.tracks[0].live_inserts[0].bundle, separate);
    studio.plugin_manager.set_hidden(&identity, false);
    assert_eq!(studio.visible_plugin_paths().count(), 3);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn installed_scan_identities_are_cached_and_survive_a_removed_alias() {
    let root = std::env::temp_dir().join(format!("rusty-plugin-identity-{}", std::process::id()));
    let real = root.join("real");
    fs::create_dir_all(real.join(".clap")).unwrap();
    fs::write(real.join(".clap/Autonatural.clap"), b"fixture").unwrap();
    fs::write(real.join(".clap/Other.clap"), b"fixture").unwrap();
    std::os::unix::fs::symlink(&real, root.join("link")).unwrap();
    let via_link = root.join("link/.clap");
    let mut studio = Studio::with_sample_rate(48_000);
    studio.install_plugin_scan(vec![
        via_link.join("Autonatural.clap"),
        via_link.join("Other.clap"),
    ]);
    let identity = real.join(".clap/Autonatural.clap").canonicalize().unwrap();
    assert_eq!(
        studio
            .plugin_catalog
            .identity(&via_link.join("Autonatural.clap")),
        identity
    );
    studio.plugin_manager.hidden.insert(identity);
    // The filter uses the identity cached at scan time: after the alias
    // disappears a redraw must not canonicalize again.
    fs::remove_file(root.join("link")).unwrap();
    assert!(!via_link.exists());
    assert_eq!(
        studio.visible_plugin_paths().cloned().collect::<Vec<_>>(),
        [via_link.join("Other.clap")]
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn blocklist_persists_but_reset_preserves_manual_disable_and_last_crash() {
    let root = std::env::temp_dir().join(format!("rusty-plugin-policy-{}", std::process::id()));
    let crashed = root.join("Crashed.clap");
    let disabled = root.join("Disabled.vst3");
    let mut manager = PluginManager::default();
    manager.disabled.insert(disabled.clone());
    assert!(!manager.record_crash(&crashed, "worker exited", false, false));
    assert!(!manager.record_crash(&crashed, "worker exited", false, false));
    assert!(manager.blocked_reason(&crashed).is_none());
    assert!(manager.record_crash(&crashed, "worker exited again", false, false));
    assert!(
        manager
            .blocked_reason(&crashed)
            .unwrap()
            .contains("3 worker failures")
    );
    assert_eq!(manager.last_crashes[&crashed], "worker exited again");
    manager.save(Some(&root)).unwrap();
    let mut restarted = PluginManager::load(Some(&root));
    assert!(restarted.blocked_reason(&crashed).is_some());
    assert!(restarted.blocked_reason(&disabled).is_some());
    manager.reset_blocklist();
    assert!(manager.blocked_reason(&crashed).is_none());
    assert_eq!(manager.last_crashes[&crashed], "worker exited again");
    restarted.reset_blocklist();
    restarted.save(Some(&root)).unwrap();
    let restored = PluginManager::load(Some(&root));
    assert!(restored.blocked_reason(&crashed).is_none());
    assert!(restored.blocked_reason(&disabled).is_some());
    fs::remove_file(root.join(PLUGIN_POLICY_PREF)).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn scan_exit_records_a_bundle_failure_and_only_blocks_a_crash_or_timeout() {
    use std::os::unix::process::ExitStatusExt;
    let mut studio = Studio::with_sample_rate(48_000);
    let ordinary = PathBuf::from("unsupported.vst3");
    let crashed = PathBuf::from("crashed.clap");
    let timed_out = PathBuf::from("timed-out.clap");
    for (path, status) in [(&ordinary, 1 << 8), (&crashed, 11), (&timed_out, 124 << 8)] {
        studio.record_plugin_scan_failure(
            path,
            PluginScanFailure::exit(std::process::ExitStatus::from_raw(status), b"fixture"),
            false,
        );
        assert!(studio.plugin_manager.scan_errors.contains_key(path));
    }
    assert!(studio.plugin_manager.blocked_reason(&ordinary).is_none());
    assert!(studio.plugin_manager.blocked_reason(&crashed).is_some());
    assert!(studio.plugin_manager.blocked_reason(&timed_out).is_some());
    assert!(
        studio.plugin_catalog.scan_error().is_none(),
        "a stale scan leaves the current selection alone"
    );
}

#[test]
#[ignore = "requires the isolated CLAP worker and fixture binaries from the workspace tests"]
fn three_isolated_worker_exits_block_the_bundle_and_reset_reloads_it() {
    super::plugin_param_tests::with_fixture(|bundle| {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        let mut track = Track::new(1, "Crash fixture", TrackKind::Audio);
        track
            .live_inserts
            .push(super::plugin_param_tests::fixture_insert(bundle.clone()));
        studio.project.tracks.push(track);
        let prior_project = studio.project.clone();
        for attempts in 1..=PLUGIN_CRASH_LIMIT {
            let graph = studio
                .compiled_graph_with_plugins(PluginGraphMode::Realtime, false)
                .unwrap();
            let runtime = studio.live_plugin_runtimes.values().next().unwrap();
            let pid = runtime.pid.load(Ordering::Relaxed);
            assert_ne!(pid, 0);
            // SAFETY: this PID belongs to the isolated worker just started by this test.
            assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
            let deadline = Instant::now() + Duration::from_secs(2);
            while !runtime.bridge.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(
                runtime.bridge.is_finished(),
                "worker exit was detected and reaped"
            );
            studio.report_plugin_worker_failures();
            studio.report_plugin_worker_failures();
            assert_eq!(
                studio.plugin_manager.crash_counts[&PluginManager::key(&bundle)],
                attempts
            );
            assert_eq!(
                studio.plugin_manager.blocked_reason(&bundle).is_some(),
                attempts == PLUGIN_CRASH_LIMIT
            );
            drop(graph);
        }
        let dry_graph = studio
            .compiled_graph_with_plugins(PluginGraphMode::Realtime, false)
            .unwrap();
        assert!(
            studio.live_plugin_runtimes.is_empty(),
            "block must prevent a fresh child process"
        );
        assert_eq!(
            studio.project.tracks[0].live_inserts[0].enabled,
            prior_project.tracks[0].live_inserts[0].enabled
        );
        drop(dry_graph);
        studio.plugin_manager.reset_blocklist();
        let graph = studio
            .compiled_graph_with_plugins(PluginGraphMode::Realtime, false)
            .unwrap();
        let runtime = studio
            .live_plugin_runtimes
            .values()
            .next()
            .expect("known-good worker reloads after reset");
        assert!(!runtime.bridge.is_finished());
        assert_eq!(runtime.class_id, "org.rusty.test.dc-param");
        drop(graph);
    });
}
