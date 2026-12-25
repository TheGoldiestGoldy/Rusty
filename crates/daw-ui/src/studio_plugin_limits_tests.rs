// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use std::os::unix::fs::PermissionsExt;

fn texts(studio: &mut Studio, supported: bool) -> String {
    let output = eg_test_context().run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            studio.plugin_limits_controls(ui, supported);
        });
    });
    let texts: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect();
    texts.join("\n")
}

#[test]
fn a_saved_choice_is_off_only_when_it_says_so() {
    let folder = std::env::temp_dir().join(format!("rusty-limits-pref-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    assert!(!saved_plugin_limits(None));
    assert!(!saved_plugin_limits(Some(&folder)), "never chosen");
    for (text, on) in [
        (&b"0\n"[..], false),
        (b"1", true),
        (b"", true),
        (b"\xff\xfe", true),
    ] {
        fs::write(folder.join(PLUGIN_LIMITS_PREF), text).unwrap();
        assert_eq!(saved_plugin_limits(Some(&folder)), on, "{text:?}");
    }
    fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn an_unsupported_system_blocks_every_plugin_only_while_limits_are_on() {
    assert_eq!(limits_problem(false, false), None);
    assert_eq!(limits_problem(false, true), None);
    assert_eq!(limits_problem(true, true), None);
    assert_eq!(limits_problem(true, false), Some(CANNOT_LIMIT));
}

#[test]
fn an_unsupported_system_is_named_beside_the_choice() {
    let mut studio = Studio::with_sample_rate(48_000);
    assert!(texts(&mut studio, false).contains("cannot limit plug-ins"));
    let supported = texts(&mut studio, true);
    assert!(supported.contains("limit plug-ins"), "{supported}");
    assert!(!supported.contains("cannot"), "{supported}");
}

/// Runs in a process of its own, because the choice covers the whole app.
#[test]
fn the_choice_reaches_every_worker_start_and_no_project_changes_it() {
    const CHILD: &str = "RUSTY_TEST_PLUGIN_LIMITS";
    if let Some(root) = std::env::var_os(CHILD) {
        return every_worker_start(Path::new(&root));
    }
    let root = std::env::temp_dir().join(format!("rusty-limits-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join(".clap")).unwrap();
    for name in ["Test.clap", "Real.clap", "Late.clap"] {
        fs::write(root.join(".clap").join(name), b"fixture").unwrap();
    }
    let worker = root.join("worker.sh");
    fs::write(
        &worker,
        "#!/bin/sh\necho \"$1 ${RUSTY_PLUGIN_LIMITS-off}\" >> \"$HOME/starts\"\n\
         [ -e \"$HOME/crash\" ] && kill -SEGV $$\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let result = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "--nocapture",
            &own_test(
                module_path!(),
                "the_choice_reaches_every_worker_start_and_no_project_changes_it",
            ),
        ])
        .env(CHILD, &root)
        .env("HOME", &root)
        .env("RUSTY_PLUGIN_WORKER", &worker)
        // A value that was only inherited is not the user's choice.
        .env(plugin_sandbox::LIMITS_ENV, "inherited")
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

fn every_worker_start(root: &Path) {
    let bundle = root.join(".clap/Test.clap");
    let mut studio = Studio::with_sample_rate(48_000);
    studio.settings.config_dir = Some(root.join("config"));
    studio.add_midi_track_with_clip(true);
    studio.selected_clip = studio
        .project
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .find(|clip| matches!(clip.kind, ClipKind::Midi(_)))
        .map(|clip| clip.id);
    let insert = ClapLiveInsert {
        uid: 1,
        bundle: bundle.clone(),
        class_id: "org.test".into(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: None,
    };
    let starts = root.join("starts");
    let start_all = |studio: &mut Studio| {
        let _ = fs::remove_file(&starts);
        studio.plugin_catalog.select(bundle.clone());
        studio.inspect_plugin_bundle();
        let (_, inspection) = studio
            .plugin_catalog
            .take_scan()
            .expect("inspection started");
        assert!(inspection.recv().unwrap().is_err());
        studio.plugin_catalog.choose_class("org.test".into());
        studio.plugin_render_start();
        let render = studio.plugin_catalog.take_render();
        let render = render.unwrap_or_else(|| panic!("render not started: {:?}", studio.error));
        assert!(render.recv().unwrap().is_err());
        assert!(prepare_live_plugin(&insert, 48_000, false, true).is_err());
        fs::read_to_string(&starts).unwrap()
    };
    let expect = |value: &str| {
        format!("inspect-clap {value}\nrender-clap-midi {value}\nstream-clap-effect {value}\n")
    };
    let keys = || {
        (
            live_adoption_key(&insert, 1, 0, 1, false, 48_000),
            rack_live_adoption_key(&insert, 1, 1, 48_000, false),
            plugin_identity(&insert, 1, None, false, 48_000),
        )
    };

    assert_eq!(start_all(&mut studio), expect("off"), "off by default");
    let before = keys();
    // On an unsupported kernel `limits_problem` refuses all of these instead.
    if !limits_supported() {
        return;
    }
    studio.set_plugin_limits(true);
    assert!(studio.plugin_manager.rebuild_pending);
    assert_eq!(start_all(&mut studio), expect("1"));
    // No running or waiting worker without limits is used again.
    let after = keys();
    assert!(before.0 != after.0 && before.1 != after.1 && before.2 != after.2);

    // Opening a project, even one that names the setting, changes nothing.
    let mut json: serde_json::Value =
        serde_json::from_slice(&daw_core::project_to_json(&studio.project, false).unwrap())
            .unwrap();
    json["plugin-limits"] = "0".into();
    json["plugin_limits"] = false.into();
    let project = root.join("song.rusty");
    fs::write(&project, json.to_string()).unwrap();
    studio.load_project_path(project);
    assert!(plugin_limits_on());
    // The choice survives a restart.
    load_plugin_limits(None);
    assert!(!plugin_limits_on());
    PluginManager::load(studio.settings.config_dir.as_deref());
    assert!(plugin_limits_on());

    crashes_with_limits_on_end_with_them(&mut studio, root);
    // Nothing had to be unblocked by hand.
    assert_eq!(start_all(&mut studio), expect("off"));
    assert!(!saved_plugin_limits(studio.settings.config_dir.as_deref()));
    assert!(!plugin_limits_on());
}

fn inspect(studio: &mut Studio, bundle: &Path) {
    studio.plugin_catalog.select(bundle.to_owned());
    studio.inspect_plugin_bundle();
}

fn finish_inspection(studio: &mut Studio) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while studio.plugin_catalog.scanning() {
        assert!(Instant::now() < deadline, "the inspection never ended");
        studio.poll_plugin_scan();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Starts with limits on and leaves them off.
fn crashes_with_limits_on_end_with_them(studio: &mut Studio, root: &Path) {
    let bundle = |name: &str| root.join(".clap").join(name);
    let (test, real, late) = (
        bundle("Test.clap"),
        bundle("Real.clap"),
        bundle("Late.clap"),
    );
    let config = studio.settings.config_dir.clone();
    let saved = || PluginManager::load(config.as_deref()).blocked;
    let blocked =
        |studio: &Studio, path: &Path| studio.plugin_manager.blocked_reason(path).is_some();
    fs::write(root.join("crash"), b"").unwrap();

    studio.set_plugin_limits(false);
    inspect(studio, &real);
    finish_inspection(studio);
    assert!(blocked(studio, &real));
    assert!(saved().contains_key(&PluginManager::key(&real)));

    studio.set_plugin_limits(true);
    assert!(blocked(studio, &real), "a real crash stays blocked");
    inspect(studio, &test);
    finish_inspection(studio);
    assert!(blocked(studio, &test), "it does not crash again and again");
    studio.save_plugin_policy();
    assert_eq!(
        saved().into_keys().collect::<Vec<_>>(),
        [PluginManager::key(&real)]
    );

    // A result that arrives after the change still belongs to the limits.
    inspect(studio, &late);
    studio.set_plugin_limits(false);
    finish_inspection(studio);
    assert!(!blocked(studio, &late));
    assert!(!blocked(studio, &test));
    assert!(blocked(studio, &real));
    assert_eq!(
        saved().into_keys().collect::<Vec<_>>(),
        [PluginManager::key(&real)]
    );
    fs::remove_file(root.join("crash")).unwrap();
}
