// SPDX-License-Identifier: GPL-3.0-or-later
// Plug-in editor windows (launch 03A). The editor runs in the insert's
// isolated worker, in an X11 window that worker owns; Rusty only asks for it
// to open or close and hears back. Which editors are open is app-session
// state kept here, never in the project. A graph rebuild starts new workers:
// editors that were open open again on the new worker.

/// An editor Rusty wants open, and what it last saw of it.
#[derive(Clone, Copy, Debug, Default)]
struct EditorWish {
    /// The worker the open command went to (see `LivePluginControl::worker_id`).
    worker: Option<usize>,
    /// Whether that worker reported the window open.
    seen_open: bool,
}

impl Studio {
    /// `"<track> · <plug-in>"`.
    fn plugin_editor_title(&self, track_id: u64, index: usize) -> String {
        let Some(track) = self.project.tracks.iter().find(|track| track.id == track_id) else {
            return "plug-in".into();
        };
        let plugin = track
            .live_inserts
            .get(index)
            .and_then(|insert| insert.bundle.file_stem())
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "plug-in".into());
        format!("{} · {plugin}", track.name)
    }

    fn plugin_editor_wanted(&self, track_id: u64, index: usize) -> bool {
        self.project.tracks.iter().find(|track| track.id == track_id)
            .and_then(|track| track.live_inserts.get(index))
            .is_some_and(|insert| insert.uid != 0 && self.plugin_editors.contains_key(&(track_id, insert.uid)))
    }

    /// EDIT key / double-click: open the editor, or close it when open.
    fn toggle_plugin_editor(&mut self, track_id: u64, index: usize) {
        self.project.ensure_insert_uids();
        let Some(uid) = self.project.tracks.iter().find(|track| track.id == track_id)
            .and_then(|track| track.live_inserts.get(index)).map(|insert| insert.uid) else { return; };
        if self.plugin_editors.remove(&(track_id, uid)).is_some() {
            if let Some(control) = self.plugin_control(track_id, index) {
                control.close_editor();
            }
            return;
        }
        self.open_plugin_editor(track_id, index);
    }

    fn open_plugin_editor(&mut self, track_id: u64, index: usize) {
        self.project.ensure_insert_uids();
        let Some(insert) = self.project.tracks.iter().find(|track| track.id == track_id)
            .and_then(|track| track.live_inserts.get(index)) else { return; };
        if insert.bundle.extension().is_some_and(|ext| ext == "lv2") {
            // Rusty does not host LV2 plug-in windows (ui:X11UI needs a UI
            // library the app does not ship). The generic parameter card is the
            // editor; say so instead of pretending a window is opening.
            self.status = "this lv2 plug-in has no rusty window; use its parameter card".into();
            return;
        }
        let Some(uid) = Some(insert.uid) else { return; };
        self.plugin_editors
            .insert((track_id, uid), EditorWish::default());
        if self.plugin_control(track_id, index).is_none() && !self.playing {
            // The editor lives in the running plug-in: start the idle engine
            // the way a MIDI keyboard would.
            self.start_monitor_driver();
        }
        self.sync_plugin_editors();
    }

    /// Plug-ins menu: open every plug-in window of the selected track.
    fn show_track_plugin_windows(&mut self) {
        let Some(track_id) = self.selected_track else {
            return;
        };
        let count = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .map_or(0, |track| track.live_inserts.len());
        let mut opened = 0;
        for index in 0..count {
            let enabled = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .and_then(|track| track.live_inserts.get(index))
                .is_some_and(|insert| insert.enabled);
            if enabled && !self.plugin_editor_wanted(track_id, index) {
                self.open_plugin_editor(track_id, index);
                opened += 1;
            }
        }
        self.status = match (count, opened) {
            (0, _) => "this track has no plug-ins".into(),
            (_, 0) => "plug-in windows are already open".into(),
            (_, n) => format!("opening {n} plug-in window(s)"),
        };
    }

    /// Each frame: send open commands to new workers, and forget editors the
    /// user closed in their own title bar.
    fn sync_plugin_editors(&mut self) {
        if self.plugin_editors.is_empty() {
            return;
        }
        let keys: Vec<(u64, u64)> = self.plugin_editors.keys().copied().collect();
        let mut forget = Vec::new();
        let mut failed = None;
        for (track_id, uid) in keys {
            let index = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .and_then(|track| track.live_inserts.iter().position(|insert| insert.uid == uid && insert.enabled));
            let Some(index) = index else {
                forget.push((track_id, uid));
                continue;
            };
            let Some(control) = self.plugin_control(track_id, index) else {
                continue;
            };
            let title = self.plugin_editor_title(track_id, index);
            let Some(wish) = self.plugin_editors.get_mut(&(track_id, uid)) else {
                continue;
            };
            if wish.worker != Some(control.worker_id()) {
                // A new worker (first open, or after a graph rebuild).
                control.open_editor(title);
                *wish = EditorWish {
                    worker: Some(control.worker_id()),
                    seen_open: false,
                };
                continue;
            }
            match control.editor_state() {
                EditorState::Open => wish.seen_open = true,
                EditorState::Closed if wish.seen_open && !control.editor_command_pending() => {
                    // Closed in its own title bar.
                    forget.push((track_id, uid));
                }
                EditorState::Failed => {
                    failed = control.editor_failure();
                    forget.push((track_id, uid));
                }
                EditorState::Closed | EditorState::Opening => {}
            }
        }
        for key in forget {
            self.plugin_editors.remove(&key);
        }
        if let Some(failure) = failed {
            self.status = failure.message().into();
        }
    }

    /// The card's editor row: EDIT, the window's state, and CRASHED + RELOAD
    /// when the worker died.
    fn plugin_editor_row(&mut self, ui: &mut egui::Ui, track_id: u64, index: usize, enabled: bool) {
        if !enabled {
            return;
        }
        let crashed = self.driver.is_some() && self.plugin_worker_crashed(track_id, index);
        let wanted = self.plugin_editor_wanted(track_id, index);
        let state = self
            .plugin_control(track_id, index)
            .map(|control| (control.editor_state(), control.editor_failure()));
        ui.horizontal(|ui| {
            if crashed {
                ui.label(
                    egui::RichText::new("CRASHED")
                        .font(eg_mono(10.0))
                        .color(RECORDING_RED),
                )
                .help(
                    "CRASHED",
                    "the plug-in stopped working. its track plays on without it (dry audio or silence) until you reload.",
                );
                if eg_key(
                    ui,
                    ("plugin-reload", track_id, index),
                    Vec2::new(64.0, 22.0),
                    "RELOAD",
                    false,
                    EgKeyStyle::Toggle,
                )
                .help("RELOAD", "start the plug-in again with its last saved settings.")
                .clicked()
                {
                    self.reload_plugin_workers();
                }
                return;
            }
            if eg_key(
                ui,
                ("plugin-edit", track_id, index),
                Vec2::new(52.0, 22.0),
                "EDIT",
                wanted,
                EgKeyStyle::Toggle,
            )
            .help(
                "EDIT",
                "open or close the plug-in's own window. double-click the plug-in's name does the same.",
            )
            .clicked()
            {
                self.toggle_plugin_editor(track_id, index);
            }
            let text = match state {
                Some((EditorState::Open, _)) => "window open",
                Some((EditorState::Opening, _)) => "opening window…",
                Some((EditorState::Failed, Some(EditorFailure::NoEditor))) => "no editor window",
                Some((EditorState::Failed, _)) => "window failed to open",
                _ if wanted => "starting plug-in…",
                _ => "",
            };
            if !text.is_empty() {
                ui.label(egui::RichText::new(text).font(eg_mono(9.0)).color(EG_ASH));
            }
        });
        if wanted {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Whether an enabled insert's worker started and then stopped.
    fn plugin_worker_crashed(&self, track_id: u64, index: usize) -> bool {
        let Some(key) = self.live_clap_controls.get(&(track_id, index)) else {
            return false;
        };
        self.live_plugin_runtimes
            .get(key)
            .is_some_and(|runtime| runtime.bridge.is_finished())
    }

    /// RELOAD: build the graph again, which starts fresh plug-in workers.
    fn reload_plugin_workers(&mut self) {
        if self.playing {
            self.restart_stream();
        } else {
            let _ = self.park_driver();
            self.start_monitor_driver();
        }
        self.status = "plug-in reloaded".into();
    }
}

#[cfg(test)]
mod plugin_editor_tests {
    use super::*;

    #[test]
    fn an_lv2_insert_opens_the_parameter_card_not_a_window() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("lv2 editor", Tempo::default());
        studio.project.tracks.clear();
        studio.project.tracks.push(Track::new(1, "Compressed", TrackKind::Audio));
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
        assert!(studio.plugin_editors.is_empty(), "no window wish was queued");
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
                let (effect, control, runtime) = prepare_live_plugin(&insert, 48_000, false, offline).unwrap();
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
        studio.plugin_autoload = false;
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
        studio.plugin_editors.insert((5, 101), EditorWish::default());
        assert!(studio.plugin_editor_wanted(5, 0));
        studio.toggle_plugin_editor(5, 0);
        assert!(!studio.plugin_editor_wanted(5, 0));
        assert_eq!(serde_json::to_string(&studio.project).unwrap(), before);
        // A removed insert forgets its window.
        studio.plugin_editors.insert((5, 303), EditorWish::default());
        studio.sync_plugin_editors();
        assert!(!studio.plugin_editors.contains_key(&(5, 303)));
    }

    #[test]
    fn opening_another_project_clears_editor_wishes_for_matching_inserts() {
        let ctx = eg_test_context();
        let creation = eframe::CreationContext::_new_kittest(ctx);
        let mut studio = Studio::new(&creation, None);
        studio.plugin_autoload = false;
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
        studio.plugin_editors.insert((5, 101), EditorWish::default());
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
                uid, bundle: PathBuf::from(format!("/no/such/{uid}.clap")),
                class_id: format!("test.{uid}"), enabled: true, state: None, last_touched: None,
                            sidechain: None,
});
        }
        studio.project.tracks.push(track);
        studio.plugin_editors.insert((5, 101), EditorWish::default());
        studio.plugin_editors.insert((5, 202), EditorWish::default());
        studio.project.track_mut(5).unwrap().live_inserts.remove(0);
        studio.sync_plugin_editors();
        assert!(!studio.plugin_editors.contains_key(&(5, 101)));
        assert!(studio.plugin_editor_wanted(5, 0));
        assert!(studio.plugin_editors.contains_key(&(5, 202)));
    }
}
