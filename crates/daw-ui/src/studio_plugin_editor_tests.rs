// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn an_lv2_insert_opens_the_parameter_card_not_a_window() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("lv2 editor", Tempo::default());
    studio.project.tracks.clear();
    studio
        .project
        .tracks
        .push(Track::new(1, "Compressed", TrackKind::Audio));
    studio.project.tracks[0].live_inserts = vec![ClapLiveInsert {
        uid: 0,
        bundle: PathBuf::from("/usr/lib/lv2/example.lv2"),
        class_id: "urn:example".into(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: None,
    }];
    studio.open_plugin_editor(1, 0);
    assert!(
        studio.plugin_editors.is_empty(),
        "no window wish was queued"
    );
    assert!(
        studio.status.contains("parameter card"),
        "status: {}",
        studio.status
    );
    assert!(!studio.status.contains("brief 300"));
    // Toggling again stays a no-op instead of recording an editor.
    studio.toggle_plugin_editor(1, 0);
    assert!(studio.plugin_editors.is_empty());
}

#[test]
fn a_stopped_engine_still_reaches_the_worker_through_control_packets() {
    super::plugin_param_tests::with_fixture(|clap| {
        let insert = super::plugin_param_tests::fixture_insert(clap);
        // No graph renders: no audio block ever reaches the worker.
        let (_effect, control, runtime) = prepare_live_clap(&insert, 48_000).unwrap();
        let state = control.capture_state(Duration::from_secs(2)).unwrap();
        assert_eq!(state.len(), 24, "the fixture saves three f64 values");
        // A close command answers with a notice, carried by a control reply.
        control.set_editor_state(EditorState::Opening);
        control.close_editor();
        let deadline = Instant::now() + Duration::from_secs(2);
        while control.editor_state() != EditorState::Closed {
            assert!(Instant::now() < deadline, "no close notice");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!control.editor_command_pending());
        assert!(!runtime.bridge.is_finished());
    });
}

#[test]
#[ignore = "requires a private RUSTY_TEST_CLAP_STATE_GATE directory and the workspace fixture"]
fn stopped_clap_saves_keep_polling_after_the_first_reply_on_both_transports() {
    let gate = PathBuf::from(std::env::var_os("RUSTY_TEST_CLAP_STATE_GATE").unwrap());
    let mut exercised = false;
    super::plugin_param_tests::with_fixture(|clap| {
        exercised = true;
        let insert = super::plugin_param_tests::fixture_insert(clap);
        for offline in [false, true] {
            // Offline selects the same CLAP pipe protocol as live fallback.
            let (effect, control, runtime) =
                prepare_live_plugin(&insert, 48_000, false, offline).unwrap();
            assert_eq!(control.editor_state(), EditorState::Closed);
            let entered = gate.join("entered");
            let hold = gate.join("hold");
            if entered.exists() {
                fs::remove_file(&entered).unwrap();
            }
            fs::write(&hold, b"").unwrap();
            std::thread::scope(|scope| {
                let save = scope.spawn(|| control.capture_state(Duration::from_secs(1)));
                let deadline = Instant::now() + Duration::from_secs(1);
                while !entered.exists() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(1));
                }
                let callback_entered = entered.exists();
                // Exceed the first control response's 20 ms collection window.
                std::thread::sleep(Duration::from_millis(75));
                fs::remove_file(&hold).unwrap();
                assert!(callback_entered, "no CLAP state request");
                assert_eq!(save.join().unwrap().unwrap().len(), 24);
            });
            assert_eq!(runtime.missed_blocks.load(Ordering::Relaxed), 0);
            assert!(!runtime.bridge.is_finished());
            drop(effect);
            runtime.bridge.join().unwrap();
        }
    });
    assert!(exercised, "the workspace CLAP worker fixture must be built");
}

#[test]
fn editor_title_names_track_and_plugin() {
    let ctx = eg_test_context();
    let creation = eframe::CreationContext::_new_kittest(ctx);
    let mut studio = Studio::new(&creation, None);
    studio.project.tracks.clear();
    let mut track = Track::new(5, "Bass", TrackKind::Midi);
    track.live_inserts.push(ClapLiveInsert {
        uid: 101,
        bundle: PathBuf::from("/usr/lib/clap/Surge XT.clap"),
        class_id: "org.surge-synth-team.surge-xt".into(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: None,
    });
    studio.project.tracks.push(track);
    assert_eq!(studio.plugin_editor_title(5, 0), "Bass · Surge XT");
    assert_eq!(studio.plugin_editor_title(9, 0), "plug-in");
}

#[test]
fn edit_toggles_a_session_wish_that_is_never_saved() {
    let ctx = eg_test_context();
    let creation = eframe::CreationContext::_new_kittest(ctx);
    let mut studio = Studio::new(&creation, None);
    studio.plugin_params.forbid_autoload();
    studio.project.tracks.clear();
    let mut track = Track::new(5, "Bass", TrackKind::Midi);
    track.live_inserts.push(ClapLiveInsert {
        uid: 101,
        bundle: PathBuf::from("/no/such/Rusty Test.clap"),
        class_id: "x".into(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: None,
    });
    studio.project.tracks.push(track);
    let before = serde_json::to_string(&studio.project).unwrap();
    studio
        .plugin_editors
        .insert((5, 101), EditorWish::default());
    assert!(studio.plugin_editor_wanted(5, 0));
    studio.toggle_plugin_editor(5, 0);
    assert!(!studio.plugin_editor_wanted(5, 0));
    assert_eq!(serde_json::to_string(&studio.project).unwrap(), before);
    // A removed insert forgets its window.
    studio
        .plugin_editors
        .insert((5, 303), EditorWish::default());
    studio.sync_plugin_editors();
    assert!(!studio.plugin_editors.contains_key(&(5, 303)));
}

#[test]
fn opening_another_project_clears_editor_wishes_for_matching_inserts() {
    let ctx = eg_test_context();
    let creation = eframe::CreationContext::_new_kittest(ctx);
    let mut studio = Studio::new(&creation, None);
    studio.plugin_params.forbid_autoload();
    let mut project = Project::new("First project", Tempo::default());
    let mut track = Track::new(5, "Bass", TrackKind::Midi);
    track.live_inserts.push(ClapLiveInsert {
        uid: 101,
        bundle: PathBuf::from("/no/such/Rusty Test.clap"),
        class_id: "x".into(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: None,
    });
    project.tracks.push(track);
    studio.install_project(
        PathBuf::from("first.rusty"),
        project.clone(),
        HashMap::new(),
        Vec::new(),
    );
    studio
        .plugin_editors
        .insert((5, 101), EditorWish::default());
    studio.sync_plugin_editors();
    assert!(studio.plugin_editor_wanted(5, 0));

    project.name = "Second project".into();
    studio.install_project(
        PathBuf::from("second.rusty"),
        project,
        HashMap::new(),
        Vec::new(),
    );
    studio.sync_plugin_editors();
    assert_eq!(studio.project.name, "Second project");
    assert!(!studio.plugin_editor_wanted(5, 0));
}

#[test]
fn editor_wishes_follow_insert_uids_after_removal_and_reordering() {
    let ctx = eg_test_context();
    let creation = eframe::CreationContext::_new_kittest(ctx);
    let mut studio = Studio::new(&creation, None);
    studio.project.tracks.clear();
    let mut track = Track::new(5, "Bass", TrackKind::Audio);
    for uid in [101, 202] {
        track.live_inserts.push(ClapLiveInsert {
            uid,
            bundle: PathBuf::from(format!("/no/such/{uid}.clap")),
            class_id: format!("test.{uid}"),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        });
    }
    studio.project.tracks.push(track);
    studio
        .plugin_editors
        .insert((5, 101), EditorWish::default());
    studio
        .plugin_editors
        .insert((5, 202), EditorWish::default());
    studio.project.track_mut(5).unwrap().live_inserts.remove(0);
    studio.sync_plugin_editors();
    assert!(!studio.plugin_editors.contains_key(&(5, 101)));
    assert!(studio.plugin_editor_wanted(5, 0));
    assert!(studio.plugin_editors.contains_key(&(5, 202)));
}
