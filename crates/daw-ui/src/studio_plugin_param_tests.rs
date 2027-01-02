// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

/// The test CLAP and the worker binary, when this run built them
/// (`cargo test --workspace`). Elsewhere the end-to-end test is skipped.
fn fixture_paths() -> Option<(PathBuf, PathBuf)> {
    let exe = std::env::current_exe().ok()?;
    let mut worker = None;
    let mut clap: Vec<PathBuf> = Vec::new();
    for dir in exe.ancestors().skip(1).take(6) {
        let candidate = dir.join("daw-plugin-host");
        if worker.is_none() && candidate.is_file() {
            worker = Some(candidate);
        }
        for place in [dir.to_path_buf(), dir.join("deps")] {
            if let Ok(entries) = fs::read_dir(place) {
                clap.extend(entries.flatten().map(|e| e.path()).filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("librusty_test_clap") && n.ends_with(".so"))
                }));
            }
        }
        if let Ok(builds) = fs::read_dir(dir.join("build").join("rusty-test-clap")) {
            clap.extend(
                builds
                    .flatten()
                    .map(|b| b.path().join("out").join("librusty_test_clap.so"))
                    .filter(|p| p.is_file()),
            );
        }
    }
    let clap = clap
        .into_iter()
        .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())?;
    Some((worker?, clap))
}

/// Returns true only when the real test CLAP and worker fixture were
/// discovered and the test body ran. Qualification tests assert this so
/// a missing fixture cannot pass as a successful measurement.
pub(in crate::studio) fn with_fixture(test: impl FnOnce(PathBuf)) -> bool {
    let Some(paths) = fixture_paths() else {
        eprintln!(
            "plugin fixture unavailable: run `cargo test --workspace` to build the test CLAP and worker"
        );
        return false;
    };
    with_fixture_paths(Some(paths), test)
}

/// Like `with_fixture`, but a missing fixture fails the test instead of
/// passing it without running the body.
pub(in crate::studio) fn with_required_fixture(test: impl FnOnce(PathBuf)) {
    assert!(with_fixture(test), "the plug-in worker must be built");
}

fn with_fixture_paths(paths: Option<(PathBuf, PathBuf)>, test: impl FnOnce(PathBuf)) -> bool {
    let Some((worker, clap)) = paths else {
        return false;
    };
    // SAFETY: tests that set this variable all point it at the same file.
    unsafe { std::env::set_var("RUSTY_PLUGIN_WORKER", worker) };
    // Inserts are recognized by their `.clap` extension.
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let bundle = std::env::temp_dir().join(format!(
        "rusty-test-clap-{}-{}.clap",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_file(&bundle);
    std::os::unix::fs::symlink(&clap, &bundle).unwrap();
    test(bundle.clone());
    let _ = fs::remove_file(&bundle);
    true
}

#[test]
fn fixture_wrapper_reports_missing_dependencies_explicitly() {
    let mut ran = false;
    let executed = with_fixture_paths(None, |_| ran = true);
    assert!(
        !executed,
        "missing fixture must report that the body did not execute"
    );
    assert!(!ran, "missing fixture must not run a qualification body");
}

pub(in crate::studio) fn fixture_insert(clap: PathBuf) -> ClapLiveInsert {
    ClapLiveInsert {
        uid: 0,
        bundle: clap,
        class_id: "org.rusty.test.dc-param".into(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: None,
    }
}

/// Run `frames` frames of a one-node graph around `effect`.
fn render(
    effect: LivePluginEffect,
    frames: usize,
    mut at: impl FnMut(usize, &mut daw_engine::AudioGraph),
) -> Vec<f32> {
    let mut builder = GraphBuilder::new(48_000);
    let mut spec = NodeSpec::audio(9, Source::Silence);
    spec.effects.add_live(effect);
    builder
        .add_node(spec)
        .add_node(NodeSpec::master(MASTER_ID))
        .route(9, MASTER_ID, 1.0);
    let mut graph = builder.build().unwrap();
    (0..frames)
        .map(|frame| {
            at(frame, &mut graph);
            graph.render_frame(frame as u64).left
        })
        .collect()
}

#[test]
fn knob_values_round_trip_through_the_real_worker_and_plugin_changes_come_back() {
    let executed = with_fixture(|clap| {
        let insert = fixture_insert(clap);
        let (effect, control, runtime) = prepare_offline_plugin(&insert, 48_000, false).unwrap();
        // The list arrived with readiness.
        let names = control
            .with_params(|t| {
                t.params
                    .iter()
                    .map(|p| p.info.name.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap();
        assert_eq!(names, ["Level", "Follower", "Hidden", "Mode"]);
        let set_at = 2_000;
        let mut echoed_at = None;
        let missed_counter = std::sync::Arc::clone(&runtime.missed_blocks);
        let schedule_counter = effect.schedule_miss_counter();
        let substituted_counter = effect.substituted_counter();
        let mut missed_before = 0u64;
        let mut missed_at_echo = 0u64;
        let mut schedule_before = 0u64;
        let mut schedule_at_echo = 0u64;
        let mut substituted_before = 0u64;
        let mut substituted_at_echo = 0u64;
        let out = render(effect, 6_000, |frame, _| {
            if frame == set_at {
                missed_before = missed_counter.load(Ordering::Relaxed);
                schedule_before = schedule_counter.load(Ordering::Relaxed);
                substituted_before = substituted_counter.load(Ordering::Relaxed);
                assert!(control.set_param(7, 0.75));
            }
            if frame > set_at
                && echoed_at.is_none()
                && control
                    .with_params(|t| t.get(8).is_some_and(|f| f.text == "-0.50 F"))
                    .unwrap()
            {
                missed_at_echo = missed_counter.load(Ordering::Relaxed);
                schedule_at_echo = schedule_counter.load(Ordering::Relaxed);
                substituted_at_echo = substituted_counter.load(Ordering::Relaxed);
                echoed_at = Some(frame);
            }
        });
        let delay = runtime.bridge_delay_blocks * LIVE_BLOCK;
        let missed = runtime.missed_blocks.load(Ordering::Relaxed);
        let schedule_misses = schedule_counter.load(Ordering::Relaxed);
        let substituted = substituted_counter.load(Ordering::Relaxed);
        drop(runtime);
        // The UI value lands at a block start plus the selected bridge delay.
        let block_start = set_at.div_ceil(LIVE_BLOCK) * LIVE_BLOCK;
        let heard = block_start + delay;
        assert_eq!(out[heard - 1], 0.0);
        assert!(out[heard..].iter().all(|s| (*s - 0.5).abs() < 1e-6));
        // The plug-in's own change (Follower) must return through the real
        // isolated worker within 1,600 frames over a 6,000-frame render
        // horizon. If scheduling delays the reply past the bound, require
        // an observed scheduling-deadline miss (distinct from an unrelated
        // substituted worker block) so runner jitter is not mistaken for
        // application latency and the 1,600-frame guard is not a tautology.
        let echoed_at = echoed_at.expect("plug-in change reached the table");
        let elapsed = echoed_at - set_at;
        if elapsed >= 1_600 {
            let round_trip_misses = missed_at_echo.saturating_sub(missed_before);
            let round_trip_schedule = schedule_at_echo.saturating_sub(schedule_before);
            let round_trip_substituted = substituted_at_echo.saturating_sub(substituted_before);
            assert!(
                round_trip_schedule > 0,
                "plug-in change took {elapsed} frames without a sequencing deadline miss during the round trip (total misses {missed}, total schedule {schedule_misses}, total substituted {substituted}, interval misses {round_trip_misses}, interval schedule {round_trip_schedule}, interval substituted {round_trip_substituted})"
            );
        }
        let level = control.with_params(|t| t.get(7).cloned()).unwrap().unwrap();
        assert_eq!((level.value, level.text.as_str()), (0.75, "0.50 V"));
    });
    assert!(
        executed,
        "real worker timing qualification did not execute: test CLAP/worker fixture unavailable"
    );
}

#[test]
fn shared_clap_bridge_keeps_audio_block_sequence_and_sample_offsets() {
    with_fixture(|clap| {
        let insert = fixture_insert(clap);
        let (mut effect, control, runtime) = prepare_live_clap(&insert, 48_000).unwrap();
        // The live entry already selected the shared worker. Allow bounded
        // waiting during this synthetic render to remove scheduler jitter.
        effect.enable_offline_wait();
        let delay = runtime.bridge_delay_blocks * LIVE_BLOCK;
        assert_eq!(
            delay, 256,
            "normal shared playback selects the measured padding"
        );
        let out = render(effect, delay + 4 * LIVE_BLOCK, |frame, _| {
            if frame == 0 {
                assert!(control.set_param(7, 0.75));
            }
        });
        runtime.bridge.join().unwrap();
        assert!(out[..delay].iter().all(|sample| *sample == 0.0));
        assert!(
            out[delay..]
                .iter()
                .all(|sample| (*sample - 0.5).abs() < 1e-6)
        );
        assert_eq!(runtime.missed_blocks.load(Ordering::Relaxed), 0);
    });
}

/// One of three edits that change nothing that is heard on a playing track.
fn structural_edit(studio: &mut Studio, edit: u64) {
    match edit % 3 {
        // Rename the track.
        0 => studio.project.tracks[0].name = format!("Renamed {edit}"),
        // Add a native device to the SAME track's rack.
        1 => studio.project.tracks[0]
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Eq3)),
        // Add a clip (a new source) to the track.
        _ => studio.project.tracks[0].clips.push(Clip {
            id: 100 + edit,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(MidiClip::new(Vec::new())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        }),
    }
}

/// The brief's PR A acceptance: twenty structural edits while a real
/// isolated worker runs must never respawn it. Each edit swaps a freshly
/// compiled graph into a live engine, so the running effect is adopted
/// the way playback does it. The child's process id is the proof — a
/// respawn gets a new one.
fn assert_twenty_edits_retain_worker(insert: ClapLiveInsert) {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    studio.project = Project::new("worker adoption", Tempo::default());
    studio.project.tracks.clear();
    studio
        .project
        .tracks
        .push(Track::new(1, "Limited", TrackKind::Audio));
    studio.project.tracks[0].live_inserts = vec![insert];
    let first = studio
        .compiled_graph_with_plugins(PluginGraphMode::Realtime, true)
        .unwrap();
    let uid = studio.project.tracks[0].live_inserts[0].uid;
    let key = *studio
        .live_plugin_controls
        .get(&(1, uid))
        .expect("the insert registered a worker");
    let pid = |studio: &Studio| {
        studio
            .live_plugin_runtimes
            .get(&key)
            .expect("worker kept its registry entry")
            .pid
            .load(Ordering::Relaxed)
    };
    let (mut controller, mut engine) = daw_engine::create_engine(first);
    controller.immediate(EngineCommand::Play).unwrap();
    let first_pid = pid(&studio);
    assert_ne!(first_pid, 0, "the worker reported its child process");
    let maps = fs::read_to_string(format!("/proc/{first_pid}/maps")).unwrap();
    assert!(
        maps.contains("memfd:rusty-live-shm"),
        "normal entry must select shared memory"
    );
    let mut revision = 0_u64;
    for edit in 0..20 {
        structural_edit(&mut studio, edit);
        let graph = studio
            .compiled_graph_with_plugins(PluginGraphMode::Realtime, true)
            .unwrap();
        revision += 1;
        if controller.replace_graph_live(graph, revision).is_err() {
            panic!("the swap was rejected at edit {edit}");
        }
        // Adoption and the crossfade happen inside these callbacks.
        let mut output = [0.0_f32; 256];
        for _ in 0..4 {
            engine.process_interleaved(&mut output, 2);
        }
        assert_eq!(
            pid(&studio),
            first_pid,
            "structural edit {edit} respawned the worker"
        );
        // SAFETY: signal zero only checks the child created by this test.
        assert_eq!(unsafe { libc::kill(first_pid as i32, 0) }, 0);
        eprintln!("edit {edit}: shared worker PID {first_pid} retained");
    }
}

#[test]
fn twenty_structural_edits_keep_the_running_worker_and_its_pid() {
    with_fixture(|clap| assert_twenty_edits_retain_worker(fixture_insert(clap)));
}

/// Twenty edits while the song plays leave no gap in the sound of a running
/// plug-in: the test CLAP's constant level is unchanged at every sample.
#[test]
fn twenty_edits_leave_a_running_plugin_whole() {
    with_required_fixture(|clap| {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("edits cut nothing", Tempo::default());
        studio.project.tracks.clear();
        studio
            .project
            .tracks
            .push(Track::new(1, "Level", TrackKind::Audio));
        studio.project.tracks[0].live_inserts = vec![fixture_insert(clap)];
        let first = studio
            .compiled_graph_with_plugins(PluginGraphMode::Realtime, true)
            .unwrap();
        let uid = studio.project.tracks[0].live_inserts[0].uid;
        let key = studio.live_plugin_controls[&(1, uid)];
        let runtime = &studio.live_plugin_runtimes[&key];
        let missed = std::sync::Arc::clone(&runtime.missed_blocks);
        assert!(runtime.control.set_param(7, 0.75));
        let (mut controller, mut engine) = daw_engine::create_engine(first);
        controller.immediate(EngineCommand::Play).unwrap();
        // Slower than real time, so the worker's replies are never late.
        let mut play = || {
            let mut output = [0.0_f32; 2 * LIVE_BLOCK];
            engine.process_interleaved(&mut output, 2);
            std::thread::sleep(std::time::Duration::from_millis(10));
            output
        };
        let whole = |sample: &f32| (*sample - 0.5).abs() < 1e-6;
        assert!(
            (0..200).any(|_| play().iter().all(whole)),
            "the plug-in never reached its level"
        );
        let missed_before = missed.load(Ordering::Relaxed);
        for edit in 0..20 {
            structural_edit(&mut studio, edit);
            let graph = studio
                .compiled_graph_with_plugins(PluginGraphMode::Realtime, true)
                .unwrap();
            assert!(
                controller.replace_graph_live(graph, edit + 1).is_ok(),
                "the swap was rejected at edit {edit}"
            );
            for _ in 0..4 {
                let output = play();
                assert!(
                    output.iter().all(whole),
                    "edit {edit} cut the plug-in: {:?}",
                    output.iter().find(|sample| !whole(sample))
                );
            }
        }
        assert_eq!(missed.load(Ordering::Relaxed), missed_before);
    });
}

#[test]
#[ignore = "requires RUSTY_TEST_VST3_BUNDLE built by the VST3 fixture harness"]
fn vst3_twenty_structural_edits_retain_the_real_pid() {
    with_fixture(|_| {
        let mut insert = fixture_insert(PathBuf::from(
            std::env::var_os("RUSTY_TEST_VST3_BUNDLE").expect("VST3 fixture bundle"),
        ));
        insert.class_id.clear();
        assert_twenty_edits_retain_worker(insert);
    });
}

#[test]
fn plugin_card_lists_and_filters_parameters_headless() {
    with_fixture(|clap| {
        let mut studio = Studio::with_sample_rate(48_000);
        let track = studio
            .project
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Audio)
            .map(|t| t.id)
            .unwrap_or_else(|| {
                studio.add_audio_track();
                studio.project.tracks.last().unwrap().id
            });
        let mut insert = fixture_insert(clap);
        insert.last_touched = Some(7);
        studio
            .project
            .track_mut(track)
            .unwrap()
            .live_inserts
            .push(insert);
        studio.project.ensure_insert_uids();
        let (_effect, _control, runtime) = prepare_offline_plugin(
            &studio.project.track_mut(track).unwrap().live_inserts[0],
            48_000,
            false,
        )
        .unwrap();
        Studio::register_live_insert(
            &mut studio.live_plugin_runtimes,
            &mut studio.live_plugin_controls,
            track,
            0,
            runtime,
            true,
        );
        studio.selected_track = Some(track);
        let uid = studio.param_search_uid(track, 0).unwrap();
        studio.plugin_params.search.insert(
            (track, uid),
            ParamSearch {
                text: "foll".into(),
                ..Default::default()
            },
        );
        let ctx = eg_test_context();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                studio.plugin_param_section(ui, track, 0, true);
            });
        });
        let filtered = studio
            .plugin_control(track, 0)
            .unwrap()
            .with_params(|t| {
                t.params
                    .iter()
                    .filter(|p| p.info.name.to_lowercase().contains("foll"))
                    .count()
            })
            .unwrap();
        assert_eq!(filtered, 1);
        // last_touched persists with the insert.
        let json = serde_json::to_string(&studio.project).unwrap();
        assert!(json.contains("\"last_touched\":7"));
        let mut back: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back.track_mut(track).unwrap().live_inserts[0].last_touched,
            Some(7)
        );
    });
}
