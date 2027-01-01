// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use std::path::Path;

thread_local! {
    /// This test's turn, kept until its thread ends.
    static TURN: std::cell::RefCell<Option<std::sync::MutexGuard<'static, ()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Point this thread's plug-in starts at the fake worker. These tests take
/// turns: without a sound card a silent stream runs as fast as it can at
/// realtime priority, and several at once starve each other's workers.
fn use_fake_worker() {
    static TURNS: Mutex<()> = Mutex::new(());
    TURN.with(|turn| {
        turn.borrow_mut()
            .get_or_insert_with(|| TURNS.lock().unwrap_or_else(|error| error.into_inner()));
    });
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/test_data/fake_plugin_worker.sh");
    TEST_HOST.with(|host| *host.borrow_mut() = Some(script));
}

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "rusty-plugin-start-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// A "bundle" whose fake worker records its process id, then runs `then`.
    fn bundle(&self, name: &str, then: &str) -> PathBuf {
        let path = self.0.join(format!("{name}.clap"));
        fs::write(
            &path,
            format!("echo $$ >> '{}'\n{then}\n", self.log().display()),
        )
        .unwrap();
        path
    }

    fn log(&self) -> PathBuf {
        self.0.join("started")
    }

    fn hold(&self) -> PathBuf {
        self.0.join("hold")
    }

    fn release(&self) {
        fs::remove_file(self.hold()).unwrap();
    }

    fn pids(&self) -> Vec<u32> {
        fs::read_to_string(self.log())
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.parse().ok())
            .collect()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const HANG: &str = "exec sleep 30";

/// Answer like the real test plug-in, one second late.
fn slow(folder: &Folder, clap: &Path) -> PathBuf {
    let worker = std::env::var("RUSTY_PLUGIN_WORKER").expect("fixture worker");
    folder.bundle(
        "slow",
        &format!(
            "shift 2; sleep 1; exec '{worker}' \"$mode\" '{}' \"$@\"",
            clap.display()
        ),
    )
}

fn insert(bundle: PathBuf) -> ClapLiveInsert {
    super::super::plugin_param_tests::fixture_insert(bundle)
}

fn studio_with(inserts: Vec<ClapLiveInsert>) -> Studio {
    let mut studio = Studio::with_project(48_000, Studio::empty_project());
    studio.view = View::Arrangement;
    let mut track = Track::new(1, "Audio", TrackKind::Audio);
    track.live_inserts = inserts;
    studio.project.tracks.push(track);
    studio.next_id = 2;
    studio
}

/// Run the frame poll until the remembered request has run.
fn wait_for_plugin_starts(studio: &mut Studio) {
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    while studio.plugin_starts.pending().is_some() {
        assert!(Instant::now() < deadline, "plug-in starts never finished");
        std::thread::sleep(Duration::from_millis(5));
        studio.poll_plugin_starts(&ctx);
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn assert_no_child_left(folder: &Folder, count: usize) {
    wait_until("the fake worker never ran", || folder.pids().len() >= count);
    wait_until("a plug-in worker was left running", || {
        folder
            .pids()
            .iter()
            .all(|pid| !Path::new(&format!("/proc/{pid}")).exists())
    });
}

fn press_play(studio: &mut Studio) -> Duration {
    let started = Instant::now();
    studio.start_playback();
    started.elapsed()
}

#[test]
fn a_slow_plugin_does_not_hold_play_and_playback_follows() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let mut studio = studio_with(vec![insert(slow(&folder, &clap))]);
        let took = press_play(&mut studio);
        assert!(took < Duration::from_millis(200), "play waited {took:?}");
        assert!(!studio.playing);
        assert_eq!(studio.status, STARTING);
        assert_eq!(studio.graph_compiles, 0);

        wait_for_plugin_starts(&mut studio);
        assert_eq!(studio.graph_compiles, 1);
        assert_eq!(studio.live_plugin_runtimes.len(), 1);
        assert!(studio.live_plugin_errors.is_empty());
        assert_eq!(
            folder.pids().len(),
            1,
            "the compile used the started worker"
        );
        assert_ne!(studio.status, STARTING);
    });
    assert!(ran);
}

#[test]
fn two_failing_plugins_start_side_by_side() {
    use_fake_worker();
    let folder = Folder::new();
    let mut studio = studio_with(vec![
        insert(folder.bundle("one", HANG)),
        insert(folder.bundle("two", HANG)),
    ]);
    let began = Instant::now();
    let took = press_play(&mut studio);
    assert!(took < Duration::from_millis(200), "play waited {took:?}");
    wait_for_plugin_starts(&mut studio);
    let elapsed = began.elapsed();
    assert!(
        elapsed < Duration::from_millis(4_500),
        "one by one: {elapsed:?}"
    );
    assert_eq!(studio.live_plugin_errors.len(), 2);
    assert!(studio.live_plugin_runtimes.is_empty());
    // The remembered failures served the compile once and are gone.
    assert_eq!(folder.pids().len(), 2);
    assert!(studio.plugin_starts.slots.is_empty());
    assert_no_child_left(&folder, 2);
}

#[test]
fn stop_project_change_and_insert_change_cancel_without_leaving_a_worker() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let ctx = egui::Context::default();
        for change in ["stop", "project", "insert"] {
            let folder = Folder::new();
            let mut studio = studio_with(vec![insert(slow(&folder, &clap))]);
            press_play(&mut studio);
            wait_until("the worker never started", || folder.pids().len() == 1);
            match change {
                "stop" => studio.stop_playback(),
                "project" => {
                    studio.project_generation += 1;
                    studio.poll_plugin_starts(&ctx);
                }
                _ => {
                    studio.project.tracks[0].live_inserts.clear();
                    studio.poll_plugin_starts(&ctx);
                }
            }
            assert!(studio.plugin_starts.pending().is_none(), "{change}");
            assert!(studio.plugin_starts.slots.is_empty(), "{change}");
            assert_no_child_left(&folder, 1);
        }
    });
    assert!(ran);
}

#[test]
fn stopping_or_changing_project_while_a_take_waits_explains_cancellation() {
    use_fake_worker();
    let ctx = egui::Context::default();
    for change in ["stop", "project"] {
        let folder = Folder::new();
        let mut studio = studio_with(vec![insert(folder.bundle("record", HANG))]);
        studio.project.tracks[0].armed = true;
        studio.toggle_recording();
        assert!(studio.plugin_starts.pending() == Some(StartRequest::Record));
        wait_until("the worker never started", || folder.pids().len() == 1);
        match change {
            "stop" => studio.stop_playback(),
            _ => {
                studio.project_generation += 1;
                studio.poll_plugin_starts(&ctx);
            }
        }
        let expected = match change {
            "stop" => "recording not started: playback was stopped while plug-ins started.",
            _ => "recording not started: the project changed while plug-ins started.",
        };
        assert_eq!(studio.error.as_deref(), Some(expected), "{change}");
        assert!(studio.plugin_starts.pending().is_none(), "{change}");
        assert_no_child_left(&folder, 1);
    }
}

#[test]
fn a_blocked_plugin_never_starts() {
    use_fake_worker();
    let folder = Folder::new();
    let mut studio = studio_with(vec![insert(folder.bundle("blocked", HANG))]);
    // No plug-in folders and nothing allowed: every bundle needs permission.
    studio.plugin_manager.folders = Some(Vec::new());
    press_play(&mut studio);
    assert!(studio.plugin_starts.pending().is_none());
    assert_eq!(studio.graph_compiles, 1);
    std::thread::sleep(Duration::from_millis(100));
    assert!(folder.pids().is_empty());
}

#[test]
fn a_state_change_discards_the_started_worker() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let mut studio = studio_with(vec![insert(slow(&folder, &clap))]);
        press_play(&mut studio);
        wait_until("the worker never started", || folder.pids().len() == 1);
        let first = folder.pids()[0];
        let changed = &mut studio.project.tracks[0].live_inserts[0];
        changed.state = Some(
            daw_core::plugin_state::PluginStateBlob::from_bytes(
                FORMAT_CLAP,
                changed.class_id.clone(),
                48_000,
                &[1, 2, 3, 4],
            )
            .unwrap(),
        );
        wait_for_plugin_starts(&mut studio);
        assert_eq!(folder.pids().len(), 2, "the new state needs its own worker");
        assert_eq!(studio.graph_compiles, 1);
        wait_until("the stale worker was left running", || {
            !Path::new(&format!("/proc/{first}")).exists()
        });
    });
    assert!(ran);
}

#[test]
fn record_waits_before_arming_and_a_second_press_calls_it_off() {
    use_fake_worker();
    let folder = Folder::new();
    let mut studio = studio_with(vec![insert(folder.bundle("record", HANG))]);
    let started = Instant::now();
    studio.toggle_recording();
    assert!(started.elapsed() < Duration::from_millis(200));
    assert!(studio.plugin_starts.pending().is_some());
    assert!(!studio.playing && !studio.audio_take_present() && !studio.midi_take_present());
    // A monitor refresh does not replace the take the user asked for.
    studio.start_monitor_driver();
    assert!(studio.plugin_starts.pending() == Some(StartRequest::Record));
    wait_until("the worker never started", || folder.pids().len() == 1);
    studio.toggle_recording();
    assert!(studio.plugin_starts.pending().is_none());
    assert_eq!(studio.status, "recording not started");
    assert_no_child_left(&folder, 1);
}

fn rack_with(track: &mut Track, plugin: ClapLiveInsert) {
    let mut chain = daw_core::device_rack::RackChain::new(11);
    chain.devices.push(RackDevice::Plugin(Box::new(plugin)));
    track.racks.push(DeviceRack {
        uid: 10,
        kind: RackKind::Audio,
        selector: 0,
        chains: vec![chain],
        macros: Default::default(),
    });
    track.device_chain = Some(daw_core::TrackDeviceChain {
        effects: vec![TrackEffectRef::Rack(10)],
        ..Default::default()
    });
}

/// The list of workers to start has to match what the compile starts, or the
/// compile is left to start one itself on the interface thread.
#[test]
fn every_worker_the_compile_needs_is_started_ahead() {
    use_fake_worker();
    let folder = Folder::new();
    let count = std::cell::Cell::new(0);
    let quick = |name: &str| {
        count.set(count.get() + 1);
        let mut quick = insert(folder.bundle(name, "exit 1"));
        quick.uid = 100 + count.get();
        quick
    };
    let mut studio = studio_with(vec![quick("audio")]);
    studio.view = View::Session;
    let mut group = Track::new(2, "Group", TrackKind::Group);
    group.live_inserts.push(quick("group"));
    let mut midi = Track::new(3, "Keys", TrackKind::Midi);
    midi.live_inserts.push(quick("instrument"));
    midi.session_slots.insert(
        30,
        Clip {
            id: 4,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(daw_core::MidiClip::new(Vec::new())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        },
    );
    let mut racked = Track::new(5, "Rack", TrackKind::Audio);
    rack_with(&mut racked, quick("rack"));
    studio.project.tracks.extend([group, midi, racked]);
    studio.project.session = Some(daw_core::session::Session {
        scenes: vec![30],
        ..Default::default()
    });
    assert!(!studio.plugins_ready(StartRequest::Monitor));
    // Audio, group and rack once, the MIDI track for monitor and lane.
    assert_eq!(studio.plugin_starts.slots.len(), 5);
    wait_until("starts never finished", || {
        studio
            .plugin_starts
            .slots
            .iter_mut()
            .all(|slot| slot.poll())
    });
    assert_eq!(folder.pids().len(), 5);
    let compiled = studio.compiled_graph();
    assert!(compiled.is_ok(), "{:?}", compiled.err());
    assert_eq!(folder.pids().len(), 5, "the compile started one itself");
}

/// The real test plug-in, which answers only once the folder is
/// released. No test has to guess how long a start takes.
fn held(folder: &Folder, clap: &Path, name: &str) -> PathBuf {
    fs::write(folder.hold(), "").unwrap();
    let worker = std::env::var("RUSTY_PLUGIN_WORKER").expect("fixture worker");
    folder.bundle(
        name,
        &format!(
            "shift 2; while [ -e '{}' ]; do sleep 0.02; done; exec '{worker}' \"$mode\" '{}' \"$@\"",
            folder.hold().display(),
            clap.display()
        ),
    )
}

/// One frame. The automation lane of `playing_studio` moves the plug-in; the
/// mark makes every capture ask for its state, as a moved value does.
fn automated_frame(studio: &mut Studio, ctx: &egui::Context) {
    for runtime in studio.live_plugin_runtimes.values() {
        runtime.control.update_params(|table| table.dirty = true);
    }
    std::thread::sleep(Duration::from_millis(2));
    studio.poll_native_plugin_edits();
    studio.poll_publication_live_rebuild();
    studio.poll_plugin_starts(ctx);
}

fn frames_until(studio: &mut Studio, what: &str, done: impl Fn(&Studio) -> bool) {
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(studio) {
        assert!(
            Instant::now() < deadline,
            "{what}: {:?} {}",
            studio.error,
            studio.status
        );
        automated_frame(studio, &ctx);
    }
}

/// The Arrangement playing one running plug-in on track 1, and an armed MIDI
/// track 2 with an empty Session slot in scene 30.
fn playing_studio(folder: &Folder, clap: &Path) -> Studio {
    let bundle = held(folder, clap, "running");
    folder.release();
    let mut studio = studio_with(vec![insert(bundle)]);
    studio.backend = Backend::Alsa;
    studio.computer_keyboard = true;
    studio.project.tracks[0].live_inserts[0].uid = 42;
    let mut lane = AutomationLane::new(AutomationTarget::PluginParam {
        insert_uid: 42,
        param_id: 7,
    });
    for beat in 0..1_000 {
        lane.set_point(MusicalTime::from_ticks(beat * PPQ), (beat % 2) as f32);
    }
    studio.project.tracks[0].automation.push(lane);
    let mut keys = Track::new(2, "Keys", TrackKind::Midi);
    keys.armed = true;
    studio.project.tracks.push(keys);
    studio.next_id = 100;
    studio.project.session = Some(daw_core::session::Session {
        scenes: vec![30],
        ..Default::default()
    });
    press_play(&mut studio);
    wait_for_plugin_starts(&mut studio);
    assert!(
        studio.playing && studio.driver.is_some(),
        "{:?}",
        studio.error
    );
    assert_eq!(studio.live_plugin_runtimes.len(), 1);
    assert_eq!(folder.pids().len(), 1);
    studio
}

#[test]
fn publication_finishes_while_automation_moves_a_running_plugin() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        for full in [false, true] {
            let folder = Folder::new();
            let mut studio = playing_studio(&folder, &clap);
            let compiles = studio.graph_compiles;
            if full {
                assert!(studio.schedule_publication_full_restart(None, None, None));
            } else {
                studio.publication_refresh_pending = Some(PendingPublicationRefresh::default());
                studio.schedule_publication_live_rebuild(None);
                assert!(studio.publication_rebuild_job.is_some());
            }
            frames_until(&mut studio, "publication never finished", |studio| {
                studio.graph_compiles > compiles && studio.publication_rebuild_job.is_none()
            });
            assert!(studio.playing && studio.publication_failure.is_none());
            // A live refresh keeps the worker, a restart starts one new one.
            assert_eq!(folder.pids().len(), 1 + usize::from(full));
            assert_eq!(studio.live_plugin_runtimes.len(), 1);
        }
    });
    assert!(ran);
}

#[test]
fn a_session_take_starts_once_while_automation_moves_a_running_plugin() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let ctx = egui::Context::default();
        let mut studio = playing_studio(&folder, &clap);
        fs::write(folder.hold(), "").unwrap();
        studio.toggle_session_take(2, 30);
        assert!(studio.plugin_starts.pending().is_some());
        wait_until("the worker never started", || folder.pids().len() == 2);
        for _ in 0..10 {
            automated_frame(&mut studio, &ctx);
        }
        // Saving the project while waiting captures the moved state too.
        let before = studio.project.tracks[0].live_inserts[0].state.clone();
        wait_until("automation never moved the plug-in", || {
            studio.capture_live_plugin_states(None);
            studio.project.tracks[0].live_inserts[0].state != before
        });
        folder.release();
        frames_until(&mut studio, "the take never started", |studio| {
            studio.midi_take_present()
        });
        assert_eq!(folder.pids().len(), 2, "a worker was started again");
        assert!(studio.plugin_starts.pending().is_none());
        studio.cancel_session_take();
    });
    assert!(ran);
}

/// A generic state-dirty notice has no origin. A plug-in can send it for
/// automation or an opaque preset, so one conservative replacement is
/// permitted; it must not cancel, duplicate or keep restarting the take.
fn automated_notice_frame(studio: &mut Studio, ctx: &egui::Context) {
    for runtime in studio.live_plugin_runtimes.values() {
        runtime.control.mark_state_dirty();
    }
    std::thread::sleep(Duration::from_millis(2));
    studio.poll_native_plugin_edits();
    studio.poll_publication_live_rebuild();
    studio.poll_plugin_starts(ctx);
}

#[test]
fn a_generic_state_notice_during_automation_restarts_at_most_once_and_keeps_the_take() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let ctx = egui::Context::default();
        let mut studio = playing_studio(&folder, &clap);
        let original_automation = studio.project.tracks[0].automation.clone();
        let tempo = studio.project.tempo_map.clone();
        let ticket = studio.session_record_ticket;
        let playback = studio.playback_instance;
        fs::write(folder.hold(), "").unwrap();
        studio.toggle_session_take(2, 30);
        assert!(studio.plugin_starts.pending().is_some());
        wait_until("the worker never started", || folder.pids().len() == 2);

        // The fixture's Level (7) is automated. Mode (21) is a separate,
        // manually movable and persisted stepped value.
        let old_control = studio.plugin_control(1, 0).unwrap();
        assert!(old_control.set_param(21, 2.0 / 3.0));
        studio.wait_for_param_echo(&old_control);
        let state_mode = |bytes: &[u8]| f64::from_le_bytes(bytes[16..24].try_into().unwrap());
        wait_until("the manual Mode never reached the old worker", || {
            old_control
                .capture_state(Duration::from_secs(2))
                .is_ok_and(|bytes| state_mode(&bytes) == 2.0)
        });
        for _ in 0..10 {
            automated_notice_frame(&mut studio, &ctx);
        }
        let before = studio.project.tracks[0].live_inserts[0].state.clone();
        wait_until("automation never moved the plug-in", || {
            studio.capture_live_plugin_states(None);
            studio.project.tracks[0].live_inserts[0].state != before
        });
        folder.release();
        wait_until("the take never started", || {
            automated_notice_frame(&mut studio, &ctx);
            studio.midi_take_present()
        });
        assert_eq!(folder.pids().len(), 3, "one conservative replacement");
        assert_eq!(studio.session_record_ticket, ticket + 1);
        assert_eq!(studio.playback_instance, playback + 1);
        assert!(studio.plugin_starts.pending().is_none());
        let target = studio.session_record_target.unwrap();
        assert_eq!((target.track, target.scene), (2, 30));
        let take = studio.midi_take.as_ref().unwrap();
        assert_eq!(take.track_id, 2);
        assert_eq!(take.tempo_map, tempo);
        let start = take.start_tick;

        // Continue reporting generic notices after the request ran. They
        // must not queue a fresh take or restart its running worker.
        for _ in 0..30 {
            automated_notice_frame(&mut studio, &ctx);
        }
        assert_eq!(folder.pids().len(), 3);
        assert_eq!(studio.session_record_ticket, ticket + 1);
        assert_eq!(studio.playback_instance, playback + 1);
        assert_eq!(studio.midi_take.as_ref().unwrap().start_tick, start);
        assert!(studio.plugin_starts.pending().is_none());
        assert_eq!(studio.project.tracks[0].automation, original_automation);
        let saved = studio.project.tracks[0].live_inserts[0]
            .state
            .as_ref()
            .unwrap()
            .decode(FORMAT_CLAP)
            .unwrap();
        assert_eq!(state_mode(&saved), 2.0, "manual Mode in saved project");
        let new_control = studio.plugin_control(1, 0).unwrap();
        let expected_level = saved_level(&studio.project.tracks[0].live_inserts[0]).unwrap();
        wait_until("replacement did not inherit captured state", || {
            new_control
                .capture_state(Duration::from_secs(2))
                .is_ok_and(|bytes| {
                    state_mode(&bytes) == 2.0
                        && ((f64::from_le_bytes(bytes[..8].try_into().unwrap()) + 1.0) / 2.0
                            - expected_level)
                            .abs()
                            < 0.01
                })
        });
        assert!(studio.error.is_none(), "{:?}", studio.error);
        studio.cancel_session_take();
    });
    assert!(ran);
}

#[test]
fn a_live_edit_keeps_the_sound_until_its_plugin_is_ready() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let mut studio = playing_studio(&folder, &clap);
        let compiles = studio.graph_compiles;
        let mut added = insert(held(&folder, &clap, "added"));
        added.uid = 77;
        studio.project.tracks[0].live_inserts.push(added);
        studio.restart_for_edit();
        assert!(studio.playing && studio.driver.is_some());
        assert_eq!(studio.status, STARTING);
        // Publication work that is dropped meanwhile must not take the edit
        // with it.
        studio.publication_refresh_pending = Some(PendingPublicationRefresh::default());
        studio.schedule_publication_live_rebuild(None);
        assert!(studio.publication_rebuild_job.is_some());
        let ctx = egui::Context::default();
        for _ in 0..5 {
            automated_frame(&mut studio, &ctx);
        }
        studio.publication_rebuild_job = None;
        studio.publication_refresh_pending = None;
        assert_eq!(studio.graph_compiles, compiles);
        folder.release();
        frames_until(&mut studio, "the edit was never heard", |studio| {
            studio.live_plugin_runtimes.len() == 2
        });
        assert!(studio.playing);
        assert_eq!(folder.pids().len(), 2, "the running worker was kept");
        assert_ne!(studio.status, STARTING);
    });
    assert!(ran);
}

#[test]
fn an_edit_neither_replaces_a_waiting_take_nor_gets_lost_with_it() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let mut studio = playing_studio(&folder, &clap);
        let compiles = studio.graph_compiles;
        fs::write(folder.hold(), "").unwrap();
        studio.toggle_session_take(2, 30);
        let waiting = studio.plugin_starts.pending();
        studio.restart_for_edit();
        assert!(
            studio.plugin_starts.pending() == waiting,
            "the take was lost"
        );
        studio.toggle_session_take(2, 30);
        assert!(studio.plugin_starts.pending().is_none());
        folder.release();
        frames_until(&mut studio, "the edit was never heard", |studio| {
            studio.graph_compiles > compiles
        });
        assert!(studio.playing && !studio.midi_take_present());
    });
    assert!(ran);
}

fn clock_input(
    studio: &mut Studio,
) -> mpsc::SyncSender<(daw_engine::midi_clock::ClockMessage, u64)> {
    let (send, receive) = mpsc::sync_channel(8);
    studio.clock_receivers.insert("clock".into(), receive);
    studio.midi_ports.insert(
        "clock".into(),
        MidiPortSetting {
            sync: true,
            ..Default::default()
        },
    );
    // No device scan: it would drop this made-up port.
    studio.midi_last_scan = Some(Instant::now() + Duration::from_secs(60));
    send
}

#[test]
fn a_clock_start_takes_over_a_waiting_request_and_its_workers() {
    use daw_engine::midi_clock::ClockMessage;
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        for record in [false, true] {
            let folder = Folder::new();
            let mut studio = studio_with(vec![insert(held(&folder, &clap, "clocked"))]);
            studio.backend = Backend::Alsa;
            let clock = clock_input(&mut studio);
            if record {
                studio.toggle_recording();
            } else {
                press_play(&mut studio);
            }
            assert!(studio.plugin_starts.pending().is_some());
            wait_until("the worker never started", || folder.pids().len() == 1);
            clock.send((ClockMessage::Start, 0)).unwrap();
            // The clock is not kept waiting for a later frame, so the worker
            // has to answer during this call.
            let hold = folder.hold();
            let release = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                fs::remove_file(hold).unwrap();
            });
            studio.poll_midi_events();
            release.join().unwrap();
            assert!(studio.playing, "{:?}", studio.error);
            assert!(studio.plugin_starts.pending().is_none());
            assert!(studio.plugin_starts.slots.is_empty());
            assert_eq!(folder.pids().len(), 1, "a duplicate worker was started");
            assert_eq!(studio.error.is_some(), record, "{:?}", studio.error);
            let compiles = studio.graph_compiles;
            let ctx = egui::Context::default();
            for _ in 0..5 {
                automated_frame(&mut studio, &ctx);
            }
            assert_eq!(studio.graph_compiles, compiles);
            assert_eq!(folder.pids().len(), 1);
            assert!(!studio.audio_take_present());
        }
    });
    assert!(ran);
}

#[test]
fn a_clock_stop_cancels_a_waiting_play() {
    use daw_engine::midi_clock::ClockMessage;
    use_fake_worker();
    let folder = Folder::new();
    let mut studio = studio_with(vec![insert(folder.bundle("stopped", HANG))]);
    let clock = clock_input(&mut studio);
    press_play(&mut studio);
    clock.send((ClockMessage::Stop, 0)).unwrap();
    studio.poll_midi_events();
    assert!(studio.plugin_starts.pending().is_none());
    studio.poll_plugin_starts(&egui::Context::default());
    assert!(studio.plugin_starts.slots.is_empty());
    assert_eq!(studio.graph_compiles, 0);
}

#[test]
fn changing_the_view_calls_off_a_waiting_recording() {
    use_fake_worker();
    for slot in [false, true] {
        let folder = Folder::new();
        let mut studio = studio_with(vec![insert(folder.bundle("view", HANG))]);
        studio.project.tracks[0].armed = true;
        if slot {
            studio.view = View::Session;
            studio.toggle_session_take(1, 30);
        } else {
            studio.toggle_recording();
        }
        assert!(studio.plugin_starts.pending().is_some());
        studio.change_view(if slot {
            View::Arrangement
        } else {
            View::Session
        });
        assert!(studio.plugin_starts.pending().is_none());
        studio.poll_plugin_starts(&egui::Context::default());
        assert!(studio.plugin_starts.slots.is_empty());
        assert_eq!(studio.graph_compiles, 0);
        assert!(studio.session_performance.is_none() && !studio.audio_take_present());
        assert_eq!(studio.status, "recording not started");
        assert!(studio.error.is_some(), "the person was not told");
    }
}

#[test]
fn a_track_stopped_while_waiting_does_not_bring_back_the_first_scene() {
    use_fake_worker();
    let folder = Folder::new();
    let mut studio = studio_with(vec![insert(folder.bundle("scene", "exit 1"))]);
    studio.view = View::Session;
    studio.project.session = Some(daw_core::session::Session {
        scenes: vec![30],
        ..Default::default()
    });
    studio.project.tracks[0].session_slots.insert(
        30,
        Clip {
            id: 4,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(daw_core::MidiClip::new(Vec::new())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        },
    );
    press_play(&mut studio);
    assert!(studio.plugin_starts.pending().is_some());
    assert_eq!(studio.session_active.len(), 1, "Play picks the first scene");
    // What the track's stop key does while nothing plays.
    studio.session_active.remove(&1);
    // Nothing may open and replace the map with what it plays.
    studio.audio_health.lost_device = Some(LostOutput {
        id: None,
        label: "gone".into(),
        backend: Backend::Alsa,
        jack_route: None,
    });
    wait_for_plugin_starts(&mut studio);
    assert_eq!(studio.graph_compiles, 1);
    assert!(studio.session_active.is_empty());
}

#[test]
fn a_panic_gives_back_its_start_permit_and_the_right_to_wait() {
    let running = Arc::new((Mutex::new(0), Condvar::new()));
    for _ in 0..=MAX_STARTING {
        let running = Arc::clone(&running);
        let start = std::thread::spawn(move || {
            let _permit = Permit::wait(running);
            panic!("a start that fails badly");
        });
        assert!(start.join().is_err());
    }
    assert_eq!(*running.0.lock().unwrap(), 0);

    let mut studio = studio_with(Vec::new());
    let work = std::panic::AssertUnwindSafe(|| {
        studio.with_plugins_in_place(|_| panic!("work that fails badly"))
    });
    assert!(std::panic::catch_unwind(work).is_err());
    assert_eq!(studio.plugin_starts.in_place, 0);
}

/// How somebody sets a value while a request waits for its plug-ins.
#[derive(Clone, Copy, Debug, PartialEq)]
enum ByHand {
    RackKnob,
    PluginWindow,
    PresetInPluginWindow,
}

/// What the worker itself plays, 0 to 1. The fixture saves Level (-1 to 1)
/// first in its state.
fn worker_level(control: &LivePluginControl) -> f64 {
    let state = control.capture_state(Duration::from_secs(2)).unwrap();
    (f64::from_le_bytes(state[..8].try_into().unwrap()) + 1.0) / 2.0
}

#[test]
fn a_rack_knob_turned_while_a_recording_waits_reaches_it() {
    set_by_hand_while_waiting(ByHand::RackKnob, true);
}

#[test]
fn a_move_in_the_plugin_window_while_a_recording_waits_reaches_it() {
    set_by_hand_while_waiting(ByHand::PluginWindow, true);
}

#[test]
fn a_move_in_the_plugin_window_while_play_waits_reaches_it() {
    set_by_hand_while_waiting(ByHand::PluginWindow, false);
}

#[test]
fn a_preset_loaded_in_the_plugin_window_while_play_waits_reaches_it() {
    set_by_hand_while_waiting(ByHand::PresetInPluginWindow, false);
}

#[test]
fn a_preset_loaded_in_the_plugin_window_while_a_recording_waits_reaches_it() {
    set_by_hand_while_waiting(ByHand::PresetInPluginWindow, true);
}

fn set_by_hand_while_waiting(by_hand: ByHand, record: bool) {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let mut plugin = insert(held(&folder, &clap, "monitored"));
        folder.release();
        plugin.uid = 42;
        let racked = by_hand == ByHand::RackKnob;
        let mut studio = studio_with(if racked {
            Vec::new()
        } else {
            vec![plugin.clone()]
        });
        if racked {
            rack_with(&mut studio.project.tracks[0], plugin);
        }
        studio.backend = Backend::Alsa;
        studio.computer_keyboard = true;
        let mut keys = Track::new(2, "Keys", TrackKind::Midi);
        keys.armed = true;
        studio.project.tracks.push(keys);
        studio.next_id = 100;
        studio.start_monitor_driver();
        wait_for_plugin_starts(&mut studio);
        assert!(studio.driver.is_some(), "{:?}", studio.error);
        let control = studio
            .live_plugin_runtimes
            .values()
            .next()
            .unwrap()
            .control
            .clone();
        if by_hand == ByHand::PresetInPluginWindow {
            // The worker holds a value that neither the project nor the
            // table of values set in Rusty will learn about.
            control.set_param(7, 0.9);
            studio.wait_for_param_echo(&control);
            control.take_params_dirty();
        }
        fs::write(folder.hold(), "").unwrap();
        if record {
            studio.toggle_recording();
        } else {
            press_play(&mut studio);
        }
        assert!(studio.transport_waits_for_plugins());
        wait_until("the worker never started", || folder.pids().len() == 2);
        match by_hand {
            ByHand::RackKnob => studio
                .apply_rack_edit(
                    1,
                    10,
                    RackEdit::PluginValue {
                        uid: 42,
                        param: 7,
                        value: Some(0.9),
                        commit: true,
                    },
                )
                .unwrap(),
            ByHand::PluginWindow => {
                control.set_param(7, 0.9);
                control.mark_param_touched(
                    7,
                    &[daw_engine::plugin_params::PluginParamValue {
                        id: 7,
                        value: 0.9,
                        text: String::new(),
                    }],
                );
                studio.wait_for_param_echo(&control);
            }
            ByHand::PresetInPluginWindow => {
                // A knob in the window first, then the preset: only the worker
                // knows that the preset set the value to 0.9.
                control.mark_param_touched(
                    7,
                    &[daw_engine::plugin_params::PluginParamValue {
                        id: 7,
                        value: 0.3,
                        text: String::new(),
                    }],
                );
                studio.poll_plugin_starts(&egui::Context::default());
                control.mark_state_dirty();
            }
        }
        folder.release();
        let ctx = egui::Context::default();
        wait_until("the request never ran", || {
            studio.poll_native_plugin_edits();
            studio.poll_plugin_starts(&ctx);
            studio.playing
        });
        // Only a preset needs a worker started from the new state.
        let starts = 2 + usize::from(by_hand == ByHand::PresetInPluginWindow);
        assert_eq!(folder.pids().len(), starts, "{by_hand:?}");
        let control = studio
            .live_plugin_runtimes
            .values()
            .next()
            .unwrap()
            .control
            .clone();
        wait_until("the value set by hand was lost", || {
            (worker_level(&control) - 0.9).abs() < 0.01
        });
        // An older value would arrive with the next blocks.
        for _ in 0..30 {
            automated_frame(&mut studio, &ctx);
        }
        assert_level(Some(worker_level(&control)), 0.9, "after a while");
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.midi_take_present(), record);
        studio.stop_playback();
    });
    assert!(ran);
}

#[test]
fn a_live_edit_leaves_the_sound_alone_when_a_publication_follows_it() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let mut studio = playing_studio(&folder, &clap);
        let playback = studio.playback_instance;
        let mut added = insert(held(&folder, &clap, "added"));
        added.uid = 77;
        studio.project.tracks[0].live_inserts.push(added);
        studio.restart_for_edit();
        studio.publication_refresh_pending = Some(PendingPublicationRefresh::default());
        studio.schedule_publication_live_rebuild(None);
        assert!(studio.publication_rebuild_job.is_some());
        folder.release();
        frames_until(&mut studio, "the edit was never heard", |studio| {
            studio.live_plugin_runtimes.len() == 2 && studio.publication_rebuild_job.is_none()
        });
        let ctx = egui::Context::default();
        let compiles = studio.graph_compiles;
        for _ in 0..10 {
            automated_frame(&mut studio, &ctx);
        }
        assert_eq!(studio.graph_compiles, compiles, "the edit was built twice");
        assert_eq!(studio.playback_instance, playback, "the sound stopped");
        assert_eq!(folder.pids().len(), 2, "plug-ins were loaded again");
        assert!(studio.playing && studio.deferred_publication_refresh.is_none());
    });
    assert!(ran);
}

/// Level (0 to 1) in an insert's saved state.
fn saved_level(insert: &ClapLiveInsert) -> Option<f64> {
    let state = insert.state.as_ref()?.decode(FORMAT_CLAP).unwrap();
    Some((f64::from_le_bytes(state[..8].try_into().unwrap()) + 1.0) / 2.0)
}

fn assert_level(found: Option<f64>, expected: f64, what: &str) {
    assert!(
        found.is_some_and(|found| (found - expected).abs() < 0.01),
        "{what}: {found:?} instead of {expected}"
    );
}

/// The file holds `level`, in the plug-in's state or beside it.
fn assert_file_keeps(file: &Project, level: f64) {
    let beside = file
        .pending_plugin_values
        .iter()
        .flat_map(|entry| &entry.values)
        .find(|(id, _)| *id == 7)
        .map(|&(_, value)| value);
    assert_level(beside.or_else(|| project_level(file)), level, "the file");
}

/// Save as the Save command does and read the file back.
fn saved_file(studio: &mut Studio, folder: &Folder) -> Project {
    let path = folder.0.join("saved.rusty");
    studio.save_project_to(path.clone(), Some(false));
    assert!(studio.save_job.is_some(), "{:?}", studio.error);
    let ctx = egui::Context::default();
    wait_until("the project was never saved", || {
        studio.poll_save(&ctx);
        studio.save_job.is_none()
    });
    daw_core::load_project_bytes(&fs::read(path).unwrap())
        .unwrap()
        .project
}

/// Set Level in a running plug-in, as its own window does.
fn move_level(studio: &Studio, track: u64, index: usize, level: f64) {
    let control = studio.plugin_control(track, index).expect("a live plug-in");
    control.set_param(7, level);
    studio.wait_for_param_echo(&control);
    wait_until("the plug-in never took the value", || {
        (worker_level(&control) - level).abs() < 0.01
    });
}

/// The Arrangement playing two copies of one plug-in on track 1: 42 at 0.9
/// and 43 at 0.2. Track 2 is an armed MIDI track.
fn playing_pair(folder: &Folder, clap: &Path) -> Studio {
    let bundle = held(folder, clap, "pair");
    folder.release();
    let mut inserts = vec![insert(bundle.clone()), insert(bundle)];
    inserts[0].uid = 42;
    inserts[1].uid = 43;
    let mut studio = studio_with(inserts);
    studio.backend = Backend::Alsa;
    studio.computer_keyboard = true;
    let mut keys = Track::new(2, "Keys", TrackKind::Midi);
    keys.armed = true;
    studio.project.tracks.push(keys);
    studio.next_id = 100;
    studio.project.session = Some(daw_core::session::Session {
        scenes: vec![30],
        ..Default::default()
    });
    press_play(&mut studio);
    wait_for_plugin_starts(&mut studio);
    assert!(studio.playing, "{:?}", studio.error);
    move_level(&studio, 1, 0, 0.9);
    move_level(&studio, 1, 1, 0.2);
    studio.capture_live_plugin_states(None);
    studio
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ChainEdit {
    Replace,
    Remove,
    Reorder,
}

#[test]
fn saving_after_replacing_a_plugin_keeps_the_old_one_out_of_the_new_one() {
    save_while_a_chain_edit_waits(ChainEdit::Replace);
}

#[test]
fn saving_after_removing_a_plugin_keeps_its_state_out_of_the_next_one() {
    save_while_a_chain_edit_waits(ChainEdit::Remove);
}

#[test]
fn saving_after_reordering_plugins_keeps_each_state_with_its_plugin() {
    save_while_a_chain_edit_waits(ChainEdit::Reorder);
}

fn save_while_a_chain_edit_waits(edit: ChainEdit) {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let mut studio = playing_pair(&folder, &clap);
        fs::write(folder.hold(), "").unwrap();
        let inserts = &mut studio.project.tracks[0].live_inserts;
        match edit {
            ChainEdit::Replace => {
                let mut other = insert(held(&folder, &clap, "other"));
                other.uid = 77;
                other.class_id = "org.rusty.test.other".into();
                inserts[0] = other;
            }
            ChainEdit::Remove => studio.project.tracks[0].remove_live_insert(0),
            ChainEdit::Reorder => inserts.swap(0, 1),
        }
        studio.restart_for_edit();
        assert!(studio.plugin_starts.pending() == Some(StartRequest::Rebuild));

        let file = saved_file(&mut studio, &folder);
        for project in [&file, &studio.project] {
            let inserts = &project.tracks[0].live_inserts;
            match edit {
                ChainEdit::Replace => {
                    assert_eq!(inserts[0].class_id, "org.rusty.test.other");
                    assert!(inserts[0].state.is_none(), "another plug-in's state");
                    assert_level(saved_level(&inserts[1]), 0.2, "the second");
                }
                ChainEdit::Remove => {
                    assert_level(saved_level(&inserts[0]), 0.2, "the one that stayed");
                }
                ChainEdit::Reorder => {
                    assert_level(saved_level(&inserts[0]), 0.2, "now first");
                    assert_level(saved_level(&inserts[1]), 0.9, "now second");
                }
            }
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        if edit == ChainEdit::Replace {
            // Nothing runs for it yet, so no card or window may reach the old
            // worker through it.
            assert!(studio.plugin_control(1, 0).is_none());
            folder.release();
            return;
        }
        // The edit is compiled with a worker that has the right values.
        folder.release();
        let compiles = studio.graph_compiles;
        frames_until(&mut studio, "the edit was never heard", |studio| {
            studio.graph_compiles > compiles
        });
        let control = studio.plugin_control(1, 0).expect("a live plug-in");
        assert_level(Some(worker_level(&control)), 0.2, "the worker now first");
    });
    assert!(ran);
}

#[test]
fn knobs_on_a_duplicated_channel_stay_on_their_own_channel_while_a_recording_waits() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let mut plugin = insert(held(&folder, &clap, "copied"));
        folder.release();
        plugin.uid = 42;
        let mut studio = studio_with(vec![plugin]);
        studio.backend = Backend::Alsa;
        studio.computer_keyboard = true;
        studio.next_id = 100;
        studio.duplicate_channels(&[1]);
        let copy = studio.selected_track.unwrap();
        assert_eq!(studio.project.tracks[1].id, copy);
        assert_eq!(studio.project.tracks[1].live_inserts[0].uid, 42);
        let mut keys = Track::new(2, "Keys", TrackKind::Midi);
        keys.armed = true;
        studio.project.tracks.push(keys);
        studio.start_monitor_driver();
        wait_for_plugin_starts(&mut studio);
        assert_eq!(studio.live_plugin_runtimes.len(), 2);
        fs::write(folder.hold(), "").unwrap();
        studio.toggle_recording();
        assert!(studio.transport_waits_for_plugins());
        wait_until("the workers never started", || folder.pids().len() == 4);
        move_level(&studio, 1, 0, 0.1);
        move_level(&studio, copy, 0, 0.9);
        folder.release();
        frames_until(&mut studio, "the recording never started", |studio| {
            studio.midi_take_present()
        });
        for (track, level) in [(1, 0.1), (copy, 0.9)] {
            let control = studio.plugin_control(track, 0).unwrap();
            wait_until("a knob reached the wrong channel", || {
                (worker_level(&control) - level).abs() < 0.01
            });
        }
        studio.stop_playback();
    });
    assert!(ran);
}

#[test]
fn duplicating_a_channel_while_a_recording_waits_keeps_a_value_set_by_hand() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let ctx = egui::Context::default();
        let mut studio = playing_pair(&folder, &clap);
        fs::write(folder.hold(), "").unwrap();
        studio.toggle_session_take(2, 30);
        assert!(studio.transport_waits_for_plugins());
        move_level(&studio, 1, 0, 0.6);
        studio.duplicate_channels(&[1]);
        let copy = studio.selected_track.unwrap();
        studio.poll_plugin_starts(&ctx);
        folder.release();
        frames_until(&mut studio, "the take never started", |studio| {
            studio.midi_take_present()
        });
        for track in [1, copy] {
            let control = studio.plugin_control(track, 0).unwrap();
            wait_until("the value set by hand was lost", || {
                (worker_level(&control) - 0.6).abs() < 0.01
            });
        }
        studio.cancel_session_take();
    });
    assert!(ran);
}

#[test]
fn saving_after_an_undo_while_a_take_waits_keeps_the_undo() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let mut studio = playing_pair(&folder, &clap);
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection.clone(), false);
        move_level(&studio, 1, 0, 0.6);
        studio.capture_live_plugin_states(Some(1));
        studio
            .history
            .observe(&mut studio.project, selection, false);
        fs::write(folder.hold(), "").unwrap();
        studio.toggle_session_take(2, 30);
        assert!(studio.transport_waits_for_plugins());
        studio.history_step(false);
        assert_level(
            saved_level(&studio.project.tracks[0].live_inserts[0]),
            0.9,
            "after undo",
        );
        let file = saved_file(&mut studio, &folder);
        for project in [&file, &studio.project] {
            let level = saved_level(&project.tracks[0].live_inserts[0]);
            assert_level(level, 0.9, "after saving");
        }
        folder.release();
        frames_until(&mut studio, "the take never started", |studio| {
            studio.midi_take_present()
        });
        let control = studio.plugin_control(1, 0).unwrap();
        assert_level(Some(worker_level(&control)), 0.9, "in the take");
        studio.cancel_session_take();
    });
    assert!(ran);
}

/// Where the plug-in of a hand-set test sits.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Channel,
    Group,
    Rack,
}

/// Level in the project's own copy of plug-in 42.
fn project_level(project: &Project) -> Option<f64> {
    let track = &project.tracks[0];
    let mut level = track.live_inserts.first().and_then(saved_level);
    for rack in &track.racks {
        rack.visit_plugins(&mut |insert, _| level = saved_level(insert));
    }
    level
}

/// Drag the knob of plug-in 42 through `levels` and let go, as its card does.
fn turn_knob(studio: &mut Studio, place: Place, levels: &[f64]) {
    if place == Place::Rack {
        for (at, &level) in levels.iter().enumerate() {
            studio
                .apply_rack_edit(
                    1,
                    10,
                    RackEdit::PluginValue {
                        uid: 42,
                        param: 7,
                        value: Some(level),
                        commit: at + 1 == levels.len(),
                    },
                )
                .unwrap();
        }
        return;
    }
    let ctx = egui::Context::default();
    let control = studio.plugin_control(1, 0).expect("a card with knobs");
    for &level in levels {
        studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::Move(7, level));
    }
    studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::End(7));
}

/// Stopped after playing once: the card shows knobs, no audio runs, and the
/// saved project holds Level 0.2. The next start is held.
fn stopped_with_knobs(folder: &Folder, clap: &Path, place: Place) -> Studio {
    stopped_with(folder, insert(held(folder, clap, "knobs")), place)
}

/// `stopped_with_knobs` for a plug-in whose start is held.
fn stopped_with(folder: &Folder, mut plugin: ClapLiveInsert, place: Place) -> Studio {
    folder.release();
    plugin.uid = 42;
    let mut studio = studio_with(Vec::new());
    studio.backend = Backend::Alsa;
    match place {
        Place::Channel => studio.project.tracks[0].live_inserts.push(plugin),
        Place::Group => {
            studio.project.tracks[0].kind = TrackKind::Group;
            studio.project.tracks[0].live_inserts.push(plugin);
        }
        Place::Rack => rack_with(&mut studio.project.tracks[0], plugin),
    }
    press_play(&mut studio);
    wait_for_plugin_starts(&mut studio);
    assert!(studio.playing, "{:?}", studio.error);
    let runtime = studio.live_plugin_runtimes.values().next().unwrap();
    let control = runtime.control.clone();
    control.set_param(7, 0.2);
    wait_until("the first value", || {
        (worker_level(&control) - 0.2).abs() < 0.01
    });
    studio.capture_live_plugin_states(None);
    assert_level(project_level(&saved_file(&mut studio, folder)), 0.2, "file");
    assert!(!studio.dirty);
    studio.stop_playback();
    assert!(studio.driver.is_none() && studio.parked_driver.is_some());
    fs::write(folder.hold(), "").unwrap();
    studio
}

/// Play until the project holds `level`, then save: the file has it and only
/// then is the project saved.
fn plays_and_saves(studio: &mut Studio, folder: &Folder, level: f64) {
    if !studio.playing && studio.plugin_starts.pending().is_none() {
        press_play(studio);
    }
    folder.release();
    frames_until(studio, "the value never reached the project", |studio| {
        studio.playing
            && project_level(&studio.project).is_some_and(|found| (found - level).abs() < 0.01)
    });
    assert!(studio.dirty, "a value the file lacks");
    let control = &studio.live_plugin_runtimes.values().next().unwrap().control;
    assert_level(Some(worker_level(control)), level, "the worker");
    let file = saved_file(studio, folder);
    assert_level(project_level(&file), level, "the file");
    assert!(!studio.dirty, "{}", studio.status);
}

fn with_stopped(place: Place, test: impl Fn(&mut Studio, &Folder)) {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let mut studio = stopped_with_knobs(&folder, &clap, place);
        test(&mut studio, &folder);
        studio.stop_playback();
    });
    assert!(ran);
}

fn a_knob_turned_while_play_waits_survives_stop_and_play(place: Place) {
    with_stopped(place, |studio, folder| {
        press_play(studio);
        assert!(studio.transport_waits_for_plugins());
        turn_knob(studio, place, &[0.5, 0.9]);
        folder.release();
        wait_for_plugin_starts(studio);
        assert!(studio.playing, "{:?}", studio.error);
        // Stop before another frame could store anything.
        studio.stop_playback();
        assert!(studio.dirty);
        fs::write(folder.hold(), "").unwrap();
        plays_and_saves(studio, folder, 0.9);
    });
}

/// No worker runs once the song is stopped, so only the file can keep the value.
#[test]
fn a_knob_turned_while_play_waits_survives_a_save_and_a_quit() {
    for place in [Place::Channel, Place::Rack] {
        for quitting in [false, true] {
            with_stopped(place, |studio, folder| {
                studio.recovery.set_state_root(folder.0.join("state"));
                press_play(studio);
                turn_knob(studio, place, &[0.5, 0.9]);
                folder.release();
                wait_for_plugin_starts(studio);
                studio.stop_playback();
                studio.dirty = false;
                assert!(studio.has_unsaved_work());
                let file = if quitting {
                    assert!(studio.autosave_before_exit());
                    studio.recovery.last_autosave_file().unwrap()
                } else {
                    let song = folder.0.join("Song.rusty");
                    studio.start_save(song.clone());
                    studio.wait_for_save();
                    assert!(!studio.has_unsaved_work(), "{:?}", studio.error);
                    song
                };
                let opened = if quitting {
                    studio.recover_from(file)
                } else {
                    studio.load_project_path(file)
                };
                assert!(opened, "{:?}", studio.error);
                // The fixture saved an earlier song where this one goes.
                fs::remove_file(folder.0.join("saved.rusty")).unwrap();
                fs::write(folder.hold(), "").unwrap();
                plays_and_saves(studio, folder, 0.9);
            });
        }
    }
}

#[test]
fn a_channel_knob_turned_while_play_waits_survives_stop_and_play() {
    a_knob_turned_while_play_waits_survives_stop_and_play(Place::Channel);
}

#[test]
fn a_group_knob_turned_while_play_waits_survives_stop_and_play() {
    a_knob_turned_while_play_waits_survives_stop_and_play(Place::Group);
}

#[test]
fn a_rack_knob_turned_while_play_waits_survives_stop_and_play() {
    a_knob_turned_while_play_waits_survives_stop_and_play(Place::Rack);
}

fn saving_while_play_waits_keeps_a_turned_knob(place: Place) {
    with_stopped(place, |studio, folder| {
        press_play(studio);
        turn_knob(studio, place, &[0.9]);
        let file = saved_file(studio, folder);
        // No state can have the value yet, so the file carries it beside one.
        assert_level(project_level(&file), 0.2, "the state in the file");
        assert_file_keeps(&file, 0.9);
        assert!(!studio.dirty, "{}", studio.status);
        plays_and_saves(studio, folder, 0.9);
    });
}

#[test]
fn saving_while_play_waits_keeps_a_turned_channel_knob() {
    saving_while_play_waits_keeps_a_turned_knob(Place::Channel);
}

#[test]
fn saving_while_play_waits_keeps_a_turned_rack_knob() {
    saving_while_play_waits_keeps_a_turned_knob(Place::Rack);
}

#[test]
fn stopping_the_wait_keeps_a_turned_knob() {
    for place in [Place::Channel, Place::Rack] {
        with_stopped(place, |studio, folder| {
            press_play(studio);
            turn_knob(studio, place, &[0.9]);
            studio.stop_playback();
            assert!(studio.plugin_starts.pending().is_none());
            let file = saved_file(studio, folder);
            assert_file_keeps(&file, 0.9);
            assert!(!studio.dirty, "{}", studio.status);
            plays_and_saves(studio, folder, 0.9);
        });
    }
}

#[test]
fn a_failed_start_keeps_a_turned_knob() {
    with_stopped(Place::Channel, |studio, folder| {
        press_play(studio);
        wait_until("the worker never started", || folder.pids().len() == 2);
        turn_knob(studio, Place::Channel, &[0.9]);
        // The waiting worker dies; the plug-in works again later.
        // SAFETY: signals the test's own child process.
        unsafe { libc::kill(folder.pids()[1] as i32, libc::SIGKILL) };
        wait_for_plugin_starts(studio);
        assert_eq!(studio.live_plugin_errors.len(), 1);
        assert!(studio.live_plugin_runtimes.is_empty());
        let file = saved_file(studio, folder);
        assert_file_keeps(&file, 0.9);
        assert!(!studio.dirty, "{}", studio.status);
        studio.stop_playback();
        plays_and_saves(studio, folder, 0.9);
    });
}

#[test]
fn a_knob_turned_while_stopped_is_kept() {
    with_stopped(Place::Channel, |studio, folder| {
        turn_knob(studio, Place::Channel, &[0.9]);
        let file = saved_file(studio, folder);
        assert_file_keeps(&file, 0.9);
        assert!(!studio.dirty, "{}", studio.status);
        plays_and_saves(studio, folder, 0.9);
    });
}

/// Stopped like `with_stopped`, with a plug-in that has the fixture's own
/// window without a display, which `turn_in_window` moves the mouse in.
fn with_window(test: impl Fn(&mut Studio, &Folder)) {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let bundle = windowed(&folder, &clap);
        let mut studio = stopped_with(&folder, insert(bundle), Place::Channel);
        // Nobody reaches a plug-in's window sooner after Stop, and a worker
        // takes that long to know that no block of its stream follows.
        std::thread::sleep(Duration::from_millis(400));
        test(&mut studio, &folder);
        studio.stop_playback();
    });
    assert!(ran);
}

/// The test plug-in with a window, held until the folder lets it start.
fn windowed(folder: &Folder, clap: &Path) -> PathBuf {
    let window = folder.0.join("window");
    fs::create_dir(&window).unwrap();
    fs::write(folder.hold(), "").unwrap();
    let worker = std::env::var("RUSTY_PLUGIN_WORKER").expect("fixture worker");
    folder.bundle(
        "window",
        &format!(
            "shift 2; while [ -e '{}' ]; do sleep 0.02; done; RUSTY_TEST_CLAP_WINDOW='{}' exec '{worker}' \"$mode\" '{}' \"$@\"",
            folder.hold().display(),
            window.display(),
            clap.display()
        ),
    )
}

/// The folder that stands for the window of one worker's plug-in.
fn window_in(folder: &Folder, worker: u32) -> PathBuf {
    folder.0.join("window").join(worker.to_string())
}

/// The window of the plug-in started last.
fn window_of(folder: &Folder) -> PathBuf {
    window_in(folder, *folder.pids().last().expect("a worker"))
}

/// Leave `name` for the plug-in's window and wait until it has taken it.
fn window_order(folder: &Folder, name: &str, text: &str) {
    window_order_in(&window_of(folder), name, text);
}

fn window_order_in(window: &Path, name: &str, text: &str) {
    let part = window.join(format!("{name}.part"));
    fs::write(&part, text).unwrap();
    fs::rename(part, window.join(name)).unwrap();
    wait_until("the plug-in's window never answered", || {
        !window.join(name).exists()
    });
}

/// Move the mouse in the plug-in's window: Level values, and `end` where the
/// button is let go. Back once the plug-in has asked Rusty for the block in
/// which it takes the value.
fn turn_in_window(folder: &Folder, steps: &str) {
    window_order(folder, "turn", steps);
}

/// Level as Rusty's card shows it.
fn card_shows(control: &LivePluginControl, level: f64) -> bool {
    card_shows_param(control, 7, level)
}

fn card_shows_param(control: &LivePluginControl, id: u32, level: f64) -> bool {
    let shown = control.with_params(|table| table.get(id).map(|param| param.value));
    shown
        .flatten()
        .is_some_and(|shown| (shown - level).abs() < 0.01)
}

/// Follower in the state of the first plug-in on the first channel.
fn saved_follower(project: &Project) -> Option<f64> {
    let insert = &project.tracks[0].live_inserts[0];
    let state = insert.state.as_ref()?.decode(FORMAT_CLAP).unwrap();
    Some((f64::from_le_bytes(state[8..16].try_into().unwrap()) + 1.0) / 2.0)
}

#[test]
fn a_knob_turned_in_the_plugins_window_while_stopped_is_in_the_file_saved_at_once() {
    with_window(|studio, folder| {
        turn_in_window(folder, "0.2 0.5 0.8 end");
        let file = saved_file(studio, folder);
        assert_level(project_level(&file), 0.9, "the file");
        assert!(studio.error.is_none(), "{:?}", studio.error);
    });
}

/// He stops, turns a knob in two plug-ins' windows and saves, all within the
/// quarter second in which a worker cannot know yet that the stream has
/// stopped. Both are slow on top of that.
#[test]
fn a_save_right_after_stop_holds_what_every_plugins_window_set_last() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let bundle = windowed(&folder, &clap);
        folder.release();
        let mut inserts = vec![insert(bundle.clone()), insert(bundle)];
        inserts[0].uid = 42;
        inserts[1].uid = 43;
        let mut studio = studio_with(inserts);
        studio.backend = Backend::Alsa;
        press_play(&mut studio);
        wait_for_plugin_starts(&mut studio);
        assert!(studio.playing, "{:?}", studio.error);
        move_level(&studio, 1, 0, 0.2);
        move_level(&studio, 1, 1, 0.3);
        studio.stop_playback();
        for worker in folder.pids() {
            let window = window_in(&folder, worker);
            fs::write(window.join("slow"), "").unwrap();
            window_order_in(&window, "turn", "0.5 0.8 end");
        }
        let file = saved_file(&mut studio, &folder);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        for insert in &file.tracks[0].live_inserts {
            assert_level(saved_level(insert), 0.9, "the file");
        }
    });
    assert!(ran);
}

#[test]
fn a_knob_turned_in_the_plugins_window_while_stopped_is_heard_after_play() {
    with_window(|studio, folder| {
        let control = studio.plugin_control(1, 0).expect("a parked plug-in");
        // Its window is open, so Rusty looks at it ten times a second.
        control.set_editor_state(EditorState::Open);
        turn_in_window(folder, "0.2 0.5");
        wait_until("the card never followed the window", || {
            card_shows(&control, 0.75)
        });
        turn_in_window(folder, "0.8 end");
        wait_until("the card never showed the last value", || {
            card_shows(&control, 0.9)
        });
        plays_and_saves(studio, folder, 0.9);
    });
}

/// A turn so quick that the button was down and up again between two of the
/// ten blocks a second: LSP's plug-ins then leave out the gesture.
#[test]
fn a_knob_flicked_in_the_plugins_window_while_stopped_is_heard_after_play() {
    with_window(|studio, folder| {
        let control = studio.plugin_control(1, 0).expect("a parked plug-in");
        control.set_editor_state(EditorState::Open);
        turn_in_window(folder, "0.5 0.8 click");
        wait_until("the card never showed the value", || {
            card_shows(&control, 0.9)
        });
        plays_and_saves(studio, folder, 0.9);
    });
}

/// He drags one knob, lets go, then clicks another control. LSP's plug-ins
/// tell of the end of the drag only with the block that holds the click.
#[test]
fn a_click_after_a_drag_in_the_plugins_window_while_stopped_is_heard_after_play() {
    with_window(|studio, folder| {
        let control = studio.plugin_control(1, 0).expect("a parked plug-in");
        control.set_editor_state(EditorState::Open);
        turn_in_window(folder, "0.8");
        wait_until("the card never showed the drag", || {
            card_shows(&control, 0.9)
        });
        turn_in_window(folder, "end f0.4");
        wait_until("the card never showed the click", || {
            card_shows_param(&control, 8, 0.7)
        });
        plays_and_saves(studio, folder, 0.9);
        assert_level(saved_follower(&studio.project), 0.7, "the clicked control");
    });
}

/// A control that follows the knob in his hand does not take it from him.
#[test]
fn a_control_that_follows_a_drag_in_the_plugins_window_leaves_it_alone() {
    with_window(|studio, folder| {
        let control = studio.plugin_control(1, 0).expect("a parked plug-in");
        control.set_editor_state(EditorState::Open);
        turn_in_window(folder, "0.8");
        wait_until("the card never showed the drag", || {
            card_shows(&control, 0.9)
        });
        turn_in_window(folder, "f0.4");
        wait_until("the card never showed the follower", || {
            card_shows_param(&control, 8, 0.7)
        });
        turn_in_window(folder, "0.6");
        wait_until("the card never showed the end of the drag", || {
            card_shows(&control, 0.8)
        });
        plays_and_saves(studio, folder, 0.8);
    });
}

/// Two knobs turned, then a preset, all in the plug-in's window. The song
/// opened again plays the preset, not a knob from before it.
#[test]
fn a_preset_chosen_in_the_plugins_window_while_stopped_is_whole_in_the_opened_song() {
    with_window(|studio, folder| {
        let control = studio.plugin_control(1, 0).expect("a parked plug-in");
        control.set_editor_state(EditorState::Open);
        turn_in_window(folder, "0.8 end");
        wait_until("the card never showed the first knob", || {
            card_shows(&control, 0.9)
        });
        turn_in_window(folder, "f0.4");
        wait_until("the card never showed the second knob", || {
            card_shows_param(&control, 8, 0.7)
        });
        studio.poll_native_plugin_edits();
        turn_in_window(folder, "-0.2 preset");
        saved_file(studio, folder);
        let song = folder.0.join("saved.rusty");
        studio.dirty = false;
        assert!(studio.load_project_path(song), "{:?}", studio.error);
        press_play(studio);
        folder.release();
        wait_for_plugin_starts(studio);
        assert!(studio.playing, "{:?}", studio.error);
        // Long enough for a value handed over at the start to arrive.
        std::thread::sleep(Duration::from_millis(300));
        let control = studio.plugin_control(1, 0).expect("a playing plug-in");
        let state = control.capture_state(Duration::from_secs(2)).unwrap();
        let plain = |at: usize| f64::from_le_bytes(state[at..at + 8].try_into().unwrap());
        for (at, what) in [(0, "Level"), (8, "Follower")] {
            let found = plain(at);
            assert!((found + 0.2).abs() < 0.01, "{what} of the preset: {found}");
        }
    });
}

#[test]
fn a_knob_turned_in_the_plugins_window_while_playing_is_heard_after_stop_and_play() {
    with_window(|studio, folder| {
        press_play(studio);
        folder.release();
        wait_for_plugin_starts(studio);
        assert!(studio.playing, "{:?}", studio.error);
        fs::write(folder.hold(), "").unwrap();
        let control = studio.plugin_control(1, 0).expect("a playing plug-in");
        // A drag over many blocks. Each value is on the card before the next,
        // and the button is let go after the last.
        for (step, level) in [("-0.4", 0.3), ("0.2", 0.6), ("0.8", 0.9)] {
            turn_in_window(folder, step);
            wait_until("the card never followed the window", || {
                card_shows(&control, level)
            });
        }
        turn_in_window(folder, "end");
        // The window answers once more after the block that ended the drag.
        window_order(folder, "count", "");
        window_order(folder, "count", "");
        studio.stop_playback();
        plays_and_saves(studio, folder, 0.9);
    });
}

#[test]
fn undo_brings_a_removed_plugin_back_as_its_window_left_it_while_stopped() {
    with_window(|studio, folder| {
        studio.set_delete_warnings(false);
        studio.history = ProjectHistory::new(&studio.project);
        turn_in_window(folder, "0.2 0.5 0.8 end");
        remove_first(studio, false);
        until_gone(studio, false);
        studio.history_step(false);
        let inserts = &studio.project.tracks[0].live_inserts;
        assert_level(saved_level(&inserts[0]), 0.9, "the removed plug-in");
    });
}

#[test]
fn a_slow_block_for_a_stopped_plugin_does_not_cost_its_worker() {
    with_window(|studio, folder| {
        // Twice as long as Rusty waits for a block of a playing stream.
        fs::write(window_of(folder).join("slow"), "").unwrap();
        turn_in_window(folder, "0.8 end");
        let file = saved_file(studio, folder);
        fs::remove_file(window_of(folder).join("slow")).unwrap();
        assert_level(project_level(&file), 0.9, "the file");
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.plugin_control(1, 0).is_some(), "the worker is gone");
    });
}

#[test]
fn a_long_drag_while_play_waits_keeps_its_end() {
    for place in [Place::Channel, Place::Rack] {
        with_stopped(place, |studio, folder| {
            press_play(studio);
            let drag: Vec<f64> = (0..=700).map(|at| 0.2 + f64::from(at) / 1_000.0).collect();
            turn_knob(studio, place, &drag);
            plays_and_saves(studio, folder, 0.9);
        });
    }
}

/// Undo in a waiting take, then turn the knob through `turns`.
fn a_knob_turned_after_an_undo_in_a_waiting_take(turns: &[f64]) {
    let level = *turns.last().unwrap();
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let ctx = egui::Context::default();
        let mut studio = playing_pair(&folder, &clap);
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection.clone(), false);
        turn_knob(&mut studio, Place::Channel, &[0.6]);
        assert_level(project_level(&studio.project), 0.6, "before undo");
        studio
            .history
            .observe(&mut studio.project, selection, false);
        fs::write(folder.hold(), "").unwrap();
        studio.toggle_session_take(2, 30);
        assert!(studio.transport_waits_for_plugins());
        studio.history_step(false);
        studio.poll_plugin_starts(&ctx);
        for &turn in turns {
            turn_knob(&mut studio, Place::Channel, &[turn]);
            studio.poll_plugin_starts(&ctx);
        }
        let file = saved_file(&mut studio, &folder);
        assert_level(project_level(&file), 0.9, "the undone state");
        assert_file_keeps(&file, *turns.last().unwrap());
        assert!(!studio.dirty, "{}", studio.status);
        folder.release();
        frames_until(&mut studio, "the value never reached the project", |s| {
            s.midi_take_present()
                && project_level(&s.project).is_some_and(|found| (found - level).abs() < 0.01)
        });
        let other = &studio.project.tracks[0].live_inserts[1];
        assert_level(saved_level(other), 0.2, "the other plug-in");
        studio.cancel_session_take();
        let file = saved_file(&mut studio, &folder);
        assert_level(project_level(&file), level, "the file");
    });
    assert!(ran);
}

#[test]
fn a_knob_turned_after_an_undo_in_a_waiting_take_is_kept() {
    a_knob_turned_after_an_undo_in_a_waiting_take(&[0.3]);
}

#[test]
fn a_knob_turned_back_to_the_undone_value_in_a_waiting_take_is_kept() {
    a_knob_turned_after_an_undo_in_a_waiting_take(&[0.3, 0.6]);
}

fn note_history(studio: &mut Studio) {
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
}

/// Play, let `edit` make undo steps, then stop. The next start is held, and
/// already waits when `waiting`.
fn edit_while_playing(
    studio: &mut Studio,
    folder: &Folder,
    waiting: bool,
    edit: impl Fn(&mut Studio),
) {
    press_play(studio);
    folder.release();
    wait_for_plugin_starts(studio);
    assert!(studio.playing, "{:?}", studio.error);
    note_history(studio);
    edit(studio);
    studio.stop_playback();
    fs::write(folder.hold(), "").unwrap();
    if waiting {
        press_play(studio);
        assert!(studio.transport_waits_for_plugins());
    }
}

/// Play for a while: neither the project nor the plug-in leaves `level`.
fn plays_at(studio: &mut Studio, folder: &Folder, level: f64) {
    assert_level(project_level(&studio.project), level, "after the step");
    if studio.plugin_starts.pending().is_none() {
        press_play(studio);
    }
    folder.release();
    frames_until(studio, "playback never started", |studio| studio.playing);
    let ctx = egui::Context::default();
    for _ in 0..30 {
        automated_frame(studio, &ctx);
    }
    assert_level(project_level(&studio.project), level, "the project");
    let control = &studio.live_plugin_runtimes.values().next().unwrap().control;
    assert_level(Some(worker_level(control)), level, "the worker");
}

fn each_place_and_wait(test: impl Fn(&mut Studio, &Folder, Place, bool)) {
    for place in [Place::Channel, Place::Rack] {
        for waiting in [false, true] {
            with_stopped(place, |studio, folder| test(studio, folder, place, waiting));
        }
    }
}

#[test]
fn undo_wins_over_a_knob_turned_before_it() {
    each_place_and_wait(|studio, folder, place, waiting| {
        edit_while_playing(studio, folder, waiting, |studio| {
            turn_knob(studio, place, &[0.9]);
            assert_level(project_level(&studio.project), 0.9, "captured");
            note_history(studio);
        });
        turn_knob(studio, place, &[0.6]);
        studio.history_step(false);
        plays_at(studio, folder, 0.2);
        note_history(studio);
        studio.stop_playback();
        studio.history_step(true);
        assert_level(project_level(&studio.project), 0.9, "redo was lost");
    });
}

#[test]
fn undo_of_only_the_last_touched_mark_takes_the_knob_back() {
    for waiting in [false, true] {
        with_stopped(Place::Channel, |studio, folder| {
            note_history(studio);
            if waiting {
                press_play(studio);
            }
            turn_knob(studio, Place::Channel, &[0.6]);
            studio.poll_plugin_starts(&egui::Context::default());
            assert_level(project_level(&studio.project), 0.2, "not captured");
            studio.history_step(false);
            assert_eq!(studio.project.tracks[0].live_inserts[0].last_touched, None);
            plays_at(studio, folder, 0.2);
        });
    }
}

#[test]
fn an_unrelated_undo_keeps_a_turned_knob() {
    each_place_and_wait(|studio, folder, place, waiting| {
        edit_while_playing(studio, folder, waiting, |studio| {
            turn_knob(studio, place, &[0.5]);
            note_history(studio);
            studio.project.tracks[0].name = "Renamed".into();
            note_history(studio);
        });
        turn_knob(studio, place, &[0.9]);
        studio.history_step(false);
        assert_eq!(studio.project.tracks[0].name, "Audio");
        plays_and_saves(studio, folder, 0.9);
    });
}

/// A busy computer, or the plug-in's own window, can move the plug-in after its
/// state was last captured. That older value is not what the user did last.
#[test]
fn an_unrelated_undo_ignores_a_value_the_plugin_took_late() {
    each_place_and_wait(|studio, folder, place, waiting| {
        edit_while_playing(studio, folder, waiting, |studio| {
            turn_knob(studio, place, &[0.3]);
            let control = studio.live_plugin_runtimes.values().next().unwrap();
            let control = control.control.clone();
            control.set_param(7, 0.5);
            wait_until("the plug-in never took the value", || {
                (worker_level(&control) - 0.5).abs() < 0.01
            });
            note_history(studio);
            studio.project.tracks[0].name = "Renamed".into();
            note_history(studio);
        });
        turn_knob(studio, place, &[0.9]);
        studio.history_step(false);
        assert_eq!(studio.project.tracks[0].name, "Audio", "{place:?}");
        plays_and_saves(studio, folder, 0.9);
    });
}

/// A preset loaded in the plug-in's window is known only to its worker, so the
/// next knob still stores it after Stop.
#[test]
fn a_knob_turned_while_stopped_stores_an_announced_state() {
    with_stopped(Place::Channel, |studio, folder| {
        edit_while_playing(studio, folder, false, |studio| {
            let control = studio.plugin_control(1, 0).unwrap();
            control.set_param(7, 0.6);
            wait_until("the plug-in never took the value", || {
                (worker_level(&control) - 0.6).abs() < 0.01
            });
            control.mark_state_dirty();
            studio.poll_native_plugin_edits();
        });
        assert_level(project_level(&studio.project), 0.2, "before the knob");
        turn_knob(studio, Place::Channel, &[0.9]);
        assert_level(project_level(&studio.project), 0.6, "the announced state");
        plays_and_saves(studio, folder, 0.9);
    });
}

#[test]
fn redo_wins_over_a_knob_turned_before_it() {
    each_place_and_wait(|studio, folder, place, waiting| {
        edit_while_playing(studio, folder, waiting, |studio| {
            for level in [0.5, 0.9] {
                turn_knob(studio, place, &[level]);
                assert_level(project_level(&studio.project), level, "captured");
                note_history(studio);
            }
        });
        studio.history_step(false);
        assert_level(project_level(&studio.project), 0.5, "after undo");
        turn_knob(studio, place, &[0.6]);
        note_history(studio);
        assert_level(project_level(&studio.project), 0.5, "still undone");
        studio.history_step(true);
        plays_at(studio, folder, 0.9);
    });
}

#[test]
fn a_history_jump_wins_over_a_knob_turned_before_it() {
    each_place_and_wait(|studio, folder, place, waiting| {
        edit_while_playing(studio, folder, waiting, |studio| {
            for level in [0.5, 0.9] {
                turn_knob(studio, place, &[level]);
                note_history(studio);
            }
        });
        let row = studio.history.position() - 2;
        turn_knob(studio, place, &[0.6]);
        studio.history_jump_to(row);
        assert_eq!(studio.history.position(), row);
        plays_at(studio, folder, 0.2);
    });
}

/// Audio blocks queue up while a busy computer holds the worker back. A state
/// asked for then is older than the knob, so it does not hold the knob's value.
#[test]
fn a_knob_a_slow_worker_has_not_taken_yet_is_not_called_saved() {
    for place in [Place::Channel, Place::Rack] {
        with_stopped(place, |studio, folder| {
            press_play(studio);
            folder.release();
            wait_for_plugin_starts(studio);
            assert!(studio.playing, "{:?}", studio.error);
            let pid = *folder.pids().last().unwrap() as i32;
            // SAFETY: signals the test's own child process.
            unsafe { libc::kill(pid, libc::SIGSTOP) };
            let resume = std::thread::spawn(move || {
                // Shorter than the bridge's 150 ms limit for one block.
                std::thread::sleep(Duration::from_millis(100));
                // SAFETY: signals the test's own child process.
                unsafe { libc::kill(pid, libc::SIGCONT) };
            });
            std::thread::sleep(Duration::from_millis(20));
            turn_knob(studio, place, &[0.9]);
            resume.join().unwrap();
            let held = project_level(&studio.project);
            assert!(
                held.is_some_and(|held| (held - 0.9).abs() < 0.01)
                    || !studio.pending_plugin_values().is_empty(),
                "{place:?}: the project holds {held:?} and calls it saved"
            );
            // `plays_and_saves` releases it again.
            fs::write(folder.hold(), "").unwrap();
            plays_and_saves(studio, folder, 0.9);
        });
    }
}

/// Stop or pause with the knob still held, then let go.
fn a_knob_held_through_stop_is_kept(place: Place, stop: fn(&mut Studio)) {
    with_stopped(place, |studio, folder| {
        press_play(studio);
        folder.release();
        wait_for_plugin_starts(studio);
        assert!(studio.playing, "{:?}", studio.error);
        let mut drag = |value, commit| {
            if place == Place::Rack {
                let (uid, param) = (42, 7);
                let edit = RackEdit::PluginValue {
                    uid,
                    param,
                    value,
                    commit,
                };
                studio.apply_rack_edit(1, 10, edit).unwrap();
            } else {
                let ctx = egui::Context::default();
                let control = studio.plugin_control(1, 0).expect("a card with knobs");
                let gesture = match value {
                    Some(level) => ParamGesture::Move(7, level),
                    None => ParamGesture::End(7),
                };
                studio.apply_param_gesture(&ctx, 1, 0, &control, gesture);
            }
            if value == Some(0.9) {
                stop(studio);
                assert!(studio.driver.is_none());
            }
        };
        drag(Some(0.5), false);
        drag(Some(0.9), false);
        drag(None, true);
        // Export renders the project's own copy.
        assert_level(project_level(&studio.project), 0.9, "the project");
        assert!(studio.dirty);
        assert_level(project_level(&saved_file(studio, folder)), 0.9, "file");
        assert!(!studio.dirty, "{}", studio.status);
    });
}

#[test]
fn a_channel_knob_held_through_stop_is_kept() {
    a_knob_held_through_stop_is_kept(Place::Channel, Studio::stop_playback);
}

#[test]
fn a_rack_knob_held_through_stop_is_kept() {
    a_knob_held_through_stop_is_kept(Place::Rack, Studio::stop_playback);
}

#[test]
fn a_knob_held_through_pause_is_kept() {
    a_knob_held_through_stop_is_kept(Place::Channel, Studio::pause_playback);
}

#[test]
fn a_wheel_turn_that_stop_interrupts_is_one_undo_step() {
    with_stopped(Place::Channel, |studio, folder| {
        press_play(studio);
        folder.release();
        wait_for_plugin_starts(studio);
        note_history(studio);
        let steps = studio.history.position();
        let ctx = egui::Context::default();
        let control = studio.plugin_control(1, 0).unwrap();
        studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::Wheel(7, 0.9));
        studio.stop_playback();
        note_history(studio);
        studio.flush_wheel_gesture(&ctx, true);
        note_history(studio);
        assert_level(project_level(&studio.project), 0.9, "the project");
        assert_eq!(studio.history.position(), steps + 1);
    });
}

/// A clip envelope in the Session moves the plug-in. Taking its state then needs
/// a second worker, which can take seconds: not something Stop may wait for.
#[test]
fn stop_starts_no_second_worker_for_a_held_knob() {
    for stop in [Studio::stop_playback, Studio::pause_playback] {
        with_stopped(Place::Channel, |studio, folder| {
            let wav = folder.0.join("loop.wav");
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut writer = hound::WavWriter::create(&wav, spec).unwrap();
            for _ in 0..24_000 {
                writer.write_sample(0_i16).unwrap();
            }
            writer.finalize().unwrap();
            let mut lane = AutomationLane::new(AutomationTarget::PluginParam {
                insert_uid: 42,
                param_id: 21,
            });
            lane.set_point(MusicalTime::ZERO, 0.0);
            studio.view = View::Session;
            studio.project.session = Some(daw_core::session::Session {
                scenes: vec![30],
                ..Default::default()
            });
            studio.project.tracks[0].session_slots.insert(
                30,
                Clip {
                    id: 4,
                    start: MusicalTime::ZERO,
                    duration: MusicalTime::from_ticks(PPQ),
                    kind: ClipKind::Audio(AudioClip::new(wav)),
                    scale_override: None,
                    envelopes: vec![daw_core::ClipEnvelope {
                        lane,
                        loop_ticks: None,
                    }],
                    session_capture: None,
                    take_id: None,
                    groove: None,
                    color: None,
                },
            );
            press_play(studio);
            folder.release();
            wait_for_plugin_starts(studio);
            assert!(studio.playing, "{:?}", studio.error);
            let control = studio.plugin_control(1, 0).unwrap();
            wait_until("the envelope never reached the plug-in", || {
                control.has_session_automation()
            });
            let ctx = egui::Context::default();
            studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::Move(7, 0.9));
            let started = folder.pids().len();
            stop(studio);
            assert_eq!(folder.pids().len(), started, "Stop started a worker");
            assert!(!studio.pending_plugin_values().is_empty() && studio.dirty);
        });
    }
}

/// The take ends when Stop has run, so Stop must not wait for a plug-in first.
#[test]
fn stop_does_not_wait_for_a_held_knob_while_recording() {
    with_stopped(Place::Channel, |studio, folder| {
        press_play(studio);
        folder.release();
        wait_for_plugin_starts(studio);
        assert!(studio.playing, "{:?}", studio.error);
        studio.recorder = Some(ActiveRecording {
            input_stream: None,
            #[cfg(feature = "native-pipewire")]
            native: None,
            tap: None,
            timing: None,
            stop: Arc::new(AtomicBool::new(false)),
            worker: None,
            dropped: Arc::new(AtomicU64::new(0)),
            path: folder.0.join("take.wav"),
            track_id: 1,
            start_frame: 0,
            arm_frame: 0,
            armed_ns: 0,
            clock: Arc::new(CaptureClock::default()),
            calibration: None,
            output_delay_frames: 0,
            preview: Arc::new(CapturePreview::new()),
            alignment: RecordingAlignment::default(),
            progress_frames: 0,
            progress_at: Instant::now(),
            passes: None,
        });
        let ctx = egui::Context::default();
        let control = studio.plugin_control(1, 0).unwrap();
        studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::Move(7, 0.9));
        studio.stop_playback();
        assert!(!studio.audio_take_present());
        assert_level(project_level(&studio.project), 0.2, "asked for a state");
        assert!(!studio.pending_plugin_values().is_empty() && studio.dirty);
        fs::write(folder.hold(), "").unwrap();
        plays_and_saves(studio, folder, 0.9);
    });
}

/// A sound set in the plug-in's own window is not in the project yet. Undo
/// after a removal must bring the plug-in back with it, in one step.
#[test]
fn undo_brings_a_removed_plugin_back_with_its_latest_sound() {
    for whole_channel in [false, true] {
        let ran = super::super::plugin_param_tests::with_fixture(|clap| {
            use_fake_worker();
            let folder = Folder::new();
            let mut studio = playing_pair(&folder, &clap);
            studio.history = ProjectHistory::new(&studio.project);
            move_level(&studio, 1, 0, 0.6);
            remove_first(&mut studio, whole_channel);
            until_gone(&mut studio, whole_channel);
            if !whole_channel {
                let left = studio.project.tracks[0].live_inserts.iter();
                let left: Vec<_> = left.map(|insert| insert.uid).collect();
                assert_eq!(left, [43], "the other plug-in stays");
            }
            let selection = studio.editor_selection();
            let history = &mut studio.history;
            history.observe(&mut studio.project, selection, false);
            assert_eq!(studio.history.undo_len(), 1, "one step");
            studio.history_step(false);
            let inserts = &studio.project.tracks[0].live_inserts;
            assert_level(saved_level(&inserts[0]), 0.6, "the removed plug-in");
            assert_level(saved_level(&inserts[1]), 0.2, "the other plug-in");
            studio.stop_playback();
        });
        assert!(ran);
    }
}

/// Stop keeps the plug-ins loaded, and their own windows still change them.
#[test]
fn undo_after_stop_brings_a_removed_plugin_back_with_its_latest_sound() {
    for whole_channel in [false, true] {
        let ran = super::super::plugin_param_tests::with_fixture(|clap| {
            use_fake_worker();
            let folder = Folder::new();
            let mut studio = playing_pair(&folder, &clap);
            studio.history = ProjectHistory::new(&studio.project);
            studio.computer_keyboard = false;
            studio.project.tracks[1].armed = false;
            move_level(&studio, 1, 0, 0.6);
            studio.stop_playback();
            assert!(studio.driver.is_none() && studio.parked_driver.is_some());
            remove_first(&mut studio, whole_channel);
            until_gone(&mut studio, whole_channel);
            if !whole_channel {
                let left = studio.project.tracks[0].live_inserts.iter();
                let left: Vec<_> = left.map(|insert| insert.uid).collect();
                assert_eq!(left, [43], "the other plug-in stays");
            }
            studio.history_step(false);
            let inserts = &studio.project.tracks[0].live_inserts;
            assert_level(saved_level(&inserts[0]), 0.6, "the removed plug-in");
        });
        assert!(ran);
    }
}

/// A plug-in inside a rack goes as a part of its own. Its sound was set in
/// its own window, so undo has to bring that back with it, in one step, and
/// the rack around it stays.
#[test]
fn undo_brings_a_plugin_removed_from_a_rack_back_with_its_latest_sound() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let mut plugin = insert(held(&folder, &clap, "part"));
        folder.release();
        plugin.uid = 42;
        let mut studio = studio_with(Vec::new());
        studio.backend = Backend::Alsa;
        rack_with(&mut studio.project.tracks[0], plugin);
        press_play(&mut studio);
        wait_for_plugin_starts(&mut studio);
        assert!(studio.playing, "{:?}", studio.error);
        let runtime = studio.live_plugin_runtimes.values().next().unwrap();
        let control = runtime.control.clone();
        control.set_param(7, 0.6);
        wait_until("the plug-in never took the value", || {
            (worker_level(&control) - 0.6).abs() < 0.01
        });
        studio.history = ProjectHistory::new(&studio.project);
        studio.remove_part(1, PartRef::Rack(RackPart::Device(42)));
        let ctx = egui::Context::default();
        wait_until("the plug-in was never removed", || {
            studio.poll_plugin_starts(&ctx);
            studio.project.tracks[0].racks[0].chains[0]
                .devices
                .is_empty()
        });
        assert!(studio.status.starts_with("removed "), "{}", studio.status);
        let selection = studio.editor_selection();
        let history = &mut studio.history;
        history.observe(&mut studio.project, selection, false);
        assert_eq!(studio.history.undo_len(), 1, "one step");
        studio.history_step(false);
        assert_level(project_level(&studio.project), 0.6, "back as it sounded");
        studio.stop_playback();
    });
    assert!(ran);
}

/// Remove plug-in 42, or the channel it is on.
fn remove_first(studio: &mut Studio, whole_channel: bool) {
    if whole_channel {
        studio.remove_tracks(&[1]);
    } else {
        studio.remove_devices(1, &[StripDevice::Insert(TrackEffectRef::Plugin(42))]);
    }
}

fn first_is_here(studio: &Studio) -> bool {
    let mut tracks = studio.project.tracks.iter();
    tracks.any(|track| track.id == 1 && track.live_inserts.iter().any(|insert| insert.uid == 42))
}

/// Frames until the removal has happened. The channel or the plug-in goes,
/// nothing else.
fn until_gone(studio: &mut Studio, whole_channel: bool) {
    let ctx = egui::Context::default();
    wait_until("the plug-in was never removed", || {
        studio.poll_plugin_starts(&ctx);
        !first_is_here(studio)
    });
    let left = studio.project.tracks.iter().any(|track| track.id == 1);
    assert_eq!(left, !whole_channel);
}

/// Track 1 runs `count` copies of a plug-in, 42 and up, whose sound was moved
/// in its own window. From now on none of them says what it sounds like.
/// Removing the file `hold` in the folder ends that.
fn silent_plugins(folder: &Folder, clap: &Path, count: u64, stopped: bool) -> (Studio, PathBuf) {
    let (bundle, gate) = state_gated_bundle(folder, clap);
    let inserts = (0..count).map(|index| {
        let mut insert = insert(bundle.clone());
        insert.uid = 42 + index;
        insert
    });
    let mut studio = studio_with(inserts.collect());
    studio.backend = Backend::Alsa;
    studio
        .project
        .tracks
        .push(Track::new(2, "Other", TrackKind::Audio));
    studio.next_id = 100;
    studio.set_delete_warnings(false);
    press_play(&mut studio);
    wait_for_plugin_starts(&mut studio);
    assert!(studio.playing, "{:?}", studio.error);
    for index in 0..count as usize {
        move_level(&studio, 1, index, 0.6);
    }
    if stopped {
        studio.stop_playback();
        assert!(studio.driver.is_none() && studio.parked_driver.is_some());
    }
    studio.history = ProjectHistory::new(&studio.project);
    let hold = gate.join("hold");
    fs::write(&hold, "").unwrap();
    (studio, hold)
}

/// No frame waits for a plug-in that does not answer, and three take no
/// longer than one. A second Delete meanwhile removes nothing else.
#[test]
fn the_window_stays_live_while_plugins_do_not_say_what_they_sound_like() {
    const FRAME: Duration = Duration::from_millis(250);
    for (count, stopped) in [(1, false), (1, true), (3, false), (3, true)] {
        let ran = super::super::plugin_param_tests::with_fixture(|clap| {
            use_fake_worker();
            let folder = Folder::new();
            let (mut studio, _hold) = silent_plugins(&folder, &clap, count, stopped);
            let before = studio.project.clone();
            let started = Instant::now();
            remove_first(&mut studio, false);
            let pressed = started.elapsed();
            eprintln!("{count} silent plug-ins, stopped {stopped}: Delete took {pressed:?}");
            assert!(pressed < FRAME, "{count}, stopped {stopped}: {pressed:?}");
            studio.ask_to_remove_channels(vec![2]);
            studio.remove_devices(1, &[StripDevice::Insert(TrackEffectRef::Plugin(43))]);
            let ctx = egui::Context::default();
            while !studio.delete_question_open() {
                assert!(started.elapsed() < Duration::from_secs(2), "one deadline");
                assert!(studio.project == before, "nothing else goes meanwhile");
                let frame = Instant::now();
                studio.poll_plugin_starts(&ctx);
                assert!(frame.elapsed() < FRAME, "{:?}", frame.elapsed());
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(
                studio.project == before,
                "a lost sound is asked about first"
            );
            studio.stop_playback();
        });
        assert!(ran);
    }
}

/// "remove insert" in the plug-in tools is the same removal as the X on the
/// device: undo brings the latest sound back, and a silent plug-in is asked
/// about first.
#[test]
fn remove_insert_keeps_the_latest_sound_for_undo() {
    for silent in [false, true] {
        let ran = super::super::plugin_param_tests::with_fixture(|clap| {
            use_fake_worker();
            let folder = Folder::new();
            let (mut studio, hold) = silent_plugins(&folder, &clap, 1, true);
            if !silent {
                fs::remove_file(&hold).unwrap();
            }
            studio.click_track_header(1, false);
            let ctx = eg_test_context();
            let draw = |studio: &mut Studio, events: Vec<egui::Event>| {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 900.0))),
                    events,
                    ..Default::default()
                };
                ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| studio.plugin_device_ui(ui));
                })
            };
            draw(&mut studio, vec![]);
            let output = draw(&mut studio, vec![]);
            let row = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == "remove insert" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            });
            let pos = row.expect("the remove insert button");
            for pressed in [true, false] {
                let button = egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                draw(&mut studio, vec![egui::Event::PointerMoved(pos), button]);
            }
            if silent {
                wait_until("nothing was asked", || {
                    studio.poll_plugin_starts(&egui::Context::default());
                    assert!(first_is_here(&studio), "gone unasked");
                    studio.delete_question_open()
                });
            } else {
                until_gone(&mut studio, false);
                studio.history_step(false);
                let insert = &studio.project.tracks[0].live_inserts[0];
                assert_level(saved_level(insert), 0.6, "after undo");
            }
        });
        assert!(ran);
    }
}

/// Play is not held up by a removal that waits, and the plug-in still goes.
#[test]
fn play_during_the_wait_starts_and_the_plugin_still_goes() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let (mut studio, hold) = silent_plugins(&folder, &clap, 1, true);
        remove_first(&mut studio, false);
        assert!(press_play(&mut studio) < Duration::from_millis(500));
        fs::remove_file(&hold).unwrap();
        let ctx = egui::Context::default();
        wait_until("neither played nor removed", || {
            studio.poll_plugin_starts(&ctx);
            assert!(!studio.delete_question_open(), "the sound was lost");
            studio.playing && !first_is_here(&studio)
        });
        studio.stop_playback();
    });
    assert!(ran);
}

/// A healthy plug-in goes without a question, whatever its neighbour does.
#[test]
fn a_silent_neighbour_does_not_raise_the_question() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let mut studio = playing_pair(&folder, &clap);
        let runtimes = &studio.live_plugin_runtimes;
        let neighbour = runtimes.values().find(|runtime| runtime.uid == 43).unwrap();
        let pid = neighbour.pid.load(Ordering::Relaxed);
        // SAFETY: signals the test's own child process.
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        wait_until("the bridge outlived its worker", || {
            neighbour.bridge.is_finished()
        });
        studio.history = ProjectHistory::new(&studio.project);
        move_level(&studio, 1, 0, 0.6);
        remove_first(&mut studio, false);
        until_gone(&mut studio, false);
        assert!(!studio.delete_question_open());
        studio.history_step(false);
        let insert = &studio.project.tracks[0].live_inserts[0];
        assert_level(saved_level(insert), 0.6, "after undo");
        studio.stop_playback();
    });
    assert!(ran);
}

/// The stream has just closed and its plug-ins are still saying what they
/// sound like. A Delete waits for that instead of taking the older sound.
#[test]
fn a_delete_while_the_stream_closes_keeps_the_latest_sound() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let (mut studio, hold) = silent_plugins(&folder, &clap, 1, false);
        studio.drop_all_drivers();
        assert!(studio.plugin_starts.closing.is_some());
        remove_first(&mut studio, false);
        assert!(first_is_here(&studio), "its latest sound is not in yet");
        fs::remove_file(&hold).unwrap();
        until_gone(&mut studio, false);
        studio.history_step(false);
        let insert = &studio.project.tracks[0].live_inserts[0];
        assert_level(saved_level(insert), 0.6, "after undo");
    });
    assert!(ran);
}

/// The tick of the first question counts when a second one has to follow.
#[test]
fn the_tick_survives_the_question_about_a_silent_plugin() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let (mut studio, _hold) = silent_plugins(&folder, &clap, 1, true);
        studio.set_delete_warnings(true);
        let ctx = eg_test_context();
        let frame = |studio: &mut Studio, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                events,
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                studio.poll_plugin_starts(ctx);
                studio.draw_delete_window(ctx);
            });
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text().starts_with("don't ask") => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
        };
        studio.ask_to_remove_channels(vec![1]);
        frame(&mut studio, vec![]);
        let pos = frame(&mut studio, vec![]).expect("the tick box");
        for pressed in [true, false] {
            let button = egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(&mut studio, vec![egui::Event::PointerMoved(pos), button]);
        }
        let enter = |pressed| egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut studio, vec![enter(true), enter(false)]);
        wait_until("nothing was asked", || {
            frame(&mut studio, vec![]);
            studio.delete_question_open()
        });
        assert!(first_is_here(&studio));
        frame(&mut studio, vec![]);
        frame(&mut studio, vec![enter(true), enter(false)]);
        assert!(!first_is_here(&studio));
        assert!(!studio.settings.delete_warnings.ask());
    });
    assert!(ran);
}

/// Undo while Rusty still waits takes the Delete back. It undoes nothing
/// else, and the plug-in does not go afterwards.
#[test]
fn undo_during_the_wait_keeps_the_plugin_and_the_edit_before_it() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let (mut studio, hold) = silent_plugins(&folder, &clap, 1, true);
        studio.project.tracks[1].volume = 0.25;
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        let undo_steps = studio.history.undo_len();
        remove_first(&mut studio, false);
        studio.history_step(false);
        assert_eq!(studio.history.undo_len(), undo_steps);
        assert_eq!(studio.project.tracks[1].volume, 0.25);
        fs::remove_file(&hold).unwrap();
        let ctx = egui::Context::default();
        let until = Instant::now() + Duration::from_millis(1_500);
        while Instant::now() < until {
            studio.poll_plugin_starts(&ctx);
            assert!(first_is_here(&studio) && !studio.delete_question_open());
            std::thread::sleep(Duration::from_millis(5));
        }
        // It can still be removed, and comes back with its latest sound.
        remove_first(&mut studio, false);
        until_gone(&mut studio, false);
        studio.history_step(false);
        let insert = &studio.project.tracks[0].live_inserts[0];
        assert_level(saved_level(insert), 0.6, "back again");
        assert_eq!(studio.project.tracks[1].volume, 0.25);
    });
    assert!(ran);
}

/// Track 1 holds a plug-in that does not answer (42) and behind it a healthy
/// one (43). Both were moved to 0.6 in their own windows.
fn silent_before_healthy(folder: &Folder, clap: &Path, stopped: bool) -> (Studio, PathBuf) {
    let healthy = held(folder, clap, "healthy");
    folder.release();
    let (bundle, gate) = state_gated_bundle(folder, clap);
    let mut inserts = vec![insert(bundle), insert(healthy)];
    inserts[0].uid = 42;
    inserts[1].uid = 43;
    let mut studio = studio_with(inserts);
    studio.backend = Backend::Alsa;
    studio.next_id = 100;
    studio.set_delete_warnings(false);
    press_play(&mut studio);
    wait_for_plugin_starts(&mut studio);
    assert!(studio.playing, "{:?}", studio.error);
    move_level(&studio, 1, 0, 0.6);
    move_level(&studio, 1, 1, 0.6);
    if stopped {
        studio.stop_playback();
    }
    studio.history = ProjectHistory::new(&studio.project);
    let hold = gate.join("hold");
    fs::write(&hold, "").unwrap();
    (studio, hold)
}

/// The answers tell how the plug-ins sounded when they were asked. What the
/// plug-in behind the removed one does after that is newer: a knob turned on
/// its card, or a preset loaded in its window.
///
/// Stopped, the test plug-in takes no value, so it cannot load a preset: it
/// only says that its sound changed. Rusty then asks it once more and keeps
/// what it holds, 0.6, and the removal is not held up.
#[test]
fn what_a_neighbour_does_during_the_wait_is_kept() {
    for (stopped, preset) in [(true, false), (false, false), (false, true), (true, true)] {
        let ran = super::super::plugin_param_tests::with_fixture(|clap| {
            use_fake_worker();
            let folder = Folder::new();
            let (mut studio, hold) = silent_before_healthy(&folder, &clap, stopped);
            let case = format!("stopped {stopped}, preset {preset}");
            let kept = if stopped && preset { 0.6 } else { 0.9 };
            remove_first(&mut studio, false);
            let ctx = egui::Context::default();
            let control = studio.plugin_control(1, 1).unwrap();
            // The healthy one has answered long before the silent one does.
            std::thread::sleep(Duration::from_millis(100));
            if preset {
                control.set_param(7, 0.9);
                studio.wait_for_param_echo(&control);
                std::thread::sleep(Duration::from_millis(100));
                // Rusty hears only that something changed, as from a window.
                control.mark_param_touched(
                    7,
                    &[daw_engine::plugin_params::PluginParamValue {
                        id: 7,
                        value: 0.3,
                        text: String::new(),
                    }],
                );
                control.mark_state_dirty();
            } else {
                studio.apply_param_gesture(&ctx, 1, 1, &control, ParamGesture::Move(7, 0.9));
                studio.apply_param_gesture(&ctx, 1, 1, &control, ParamGesture::End(7));
            }
            assert_eq!(studio.error, None, "{case}");
            assert!(first_is_here(&studio), "{case}: it still waits");
            fs::remove_file(&hold).unwrap();
            until_gone(&mut studio, false);
            let path = folder.0.join("after.rusty");
            studio.save_project_to(path.clone(), Some(false));
            wait_until("the song was never saved", || {
                studio.poll_save(&ctx);
                studio.save_job.is_none()
            });
            assert_file_keeps(
                &daw_core::load_project_bytes(&fs::read(&path).unwrap())
                    .unwrap()
                    .project,
                kept,
            );
            if stopped {
                press_play(&mut studio);
            }
            wait_for_plugin_starts(&mut studio);
            assert!(studio.playing, "{case}: {:?}", studio.error);
            assert_eq!(studio.project.tracks[0].live_inserts[0].uid, 43);
            let control = studio.plugin_control(1, 0).unwrap();
            wait_until(&format!("{case}: the next Play is older"), || {
                (worker_level(&control) - kept).abs() < 0.01
            });
            studio.stop_playback();
        });
        assert!(ran);
    }
}

/// A Delete pressed while another one still waits for its plug-ins is not
/// lost. It follows when the first is done, as a step of its own. The same
/// one pressed again is one removal.
#[test]
fn a_second_delete_during_the_wait_follows_the_first() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let (mut studio, hold) = silent_plugins(&folder, &clap, 1, false);
        let before = studio.project.clone();
        remove_first(&mut studio, false);
        remove_first(&mut studio, false);
        assert!(studio.remove_tracks(&[2]), "it goes in its turn");
        assert!(studio.project == before, "nothing goes meanwhile");
        fs::remove_file(&hold).unwrap();
        let ctx = egui::Context::default();
        wait_until("the second delete never happened", || {
            studio.poll_plugin_starts(&ctx);
            studio.project.tracks.iter().all(|track| track.id != 2)
        });
        assert!(!first_is_here(&studio), "the first went first");
        assert_eq!(studio.project.tracks.len(), 1);
        let selection = studio.editor_selection();
        let history = &mut studio.history;
        history.observe(&mut studio.project, selection, false);
        assert_eq!(studio.history.undo_len(), 2, "a step each");
        studio.history_step(false);
        assert_eq!(studio.project.tracks.len(), 2, "the channel is back");
        assert!(!first_is_here(&studio));
        studio.history_step(false);
        let insert = &studio.project.tracks[0].live_inserts[0];
        assert_level(saved_level(insert), 0.6, "the plug-in is back");
        studio.stop_playback();
    });
    assert!(ran);
}

/// A rack on `track`, behind its plug-ins: rack 19, chain 20, a delay 21.
fn delay_rack(track: &mut Track) {
    let mut delay = BuiltinEffect::new(BuiltinEffectKind::Delay);
    delay.uid = 21;
    let mut chain = daw_core::device_rack::RackChain::new(20);
    chain.devices.push(RackDevice::Builtin(Box::new(delay)));
    track.racks.push(DeviceRack {
        uid: 19,
        kind: RackKind::Audio,
        selector: 0,
        chains: vec![chain],
        macros: Default::default(),
    });
    let inserts = track.live_inserts.iter();
    let mut effects: Vec<_> = inserts
        .map(|insert| TrackEffectRef::Plugin(insert.uid))
        .collect();
    effects.push(TrackEffectRef::Rack(19));
    track.device_chain = Some(daw_core::TrackDeviceChain {
        effects,
        ..Default::default()
    });
}

fn delay_is_here(studio: &Studio, track: u64) -> bool {
    let mut tracks = studio.project.tracks.iter();
    let track = tracks.find(|found| found.id == track);
    track.is_some_and(|track| !track.racks[0].chains[0].devices.is_empty())
}

/// A part of a rack on another channel, deleted while the first Delete still
/// waits, goes in its turn and is an undo step of its own.
#[test]
fn a_rack_part_deleted_during_the_wait_follows_the_first() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let (mut studio, hold) = silent_plugins(&folder, &clap, 1, false);
        delay_rack(&mut studio.project.tracks[1]);
        studio.project.validate_racks().unwrap();
        studio.history = ProjectHistory::new(&studio.project);
        let before = studio.project.clone();
        remove_first(&mut studio, false);
        studio.remove_part(2, PartRef::Rack(RackPart::Device(21)));
        assert!(studio.project == before, "nothing goes meanwhile");
        assert!(
            studio.status.ends_with(", then DELAY…"),
            "{}",
            studio.status
        );
        fs::remove_file(&hold).unwrap();
        let ctx = egui::Context::default();
        wait_until("the part never went", || {
            studio.poll_plugin_starts(&ctx);
            !delay_is_here(&studio, 2)
        });
        assert!(!first_is_here(&studio), "the first went first");
        let selection = studio.editor_selection();
        let history = &mut studio.history;
        history.observe(&mut studio.project, selection, false);
        assert_eq!(studio.history.undo_len(), 2, "a step each");
        studio.history_step(false);
        assert!(delay_is_here(&studio, 2), "the delay is back");
        assert!(!first_is_here(&studio));
        studio.stop_playback();
    });
    assert!(ran);
}

/// A part that waits behind the Delete of its own channel has gone with the
/// channel when its turn comes. Rusty has nothing to say about it.
#[test]
fn a_rack_part_queued_behind_its_own_channel_goes_with_it_quietly() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let (mut studio, hold) = silent_plugins(&folder, &clap, 1, false);
        delay_rack(&mut studio.project.tracks[0]);
        studio.project.validate_racks().unwrap();
        studio.history = ProjectHistory::new(&studio.project);
        remove_first(&mut studio, true);
        studio.remove_part(1, PartRef::Rack(RackPart::Device(21)));
        fs::remove_file(&hold).unwrap();
        until_gone(&mut studio, true);
        let said = studio.status.clone();
        let ctx = egui::Context::default();
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            studio.poll_plugin_starts(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!studio.plugin_starts.removals.waiting(), "nothing waits");
        assert_eq!(studio.status, said, "nothing new is said");
        assert!(!said.contains("not found"), "{said}");
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let selection = studio.editor_selection();
        let history = &mut studio.history;
        history.observe(&mut studio.project, selection, false);
        assert_eq!(studio.history.undo_len(), 1, "one step: the channel");
        studio.stop_playback();
    });
    assert!(ran);
}

/// Undo during the wait takes back what was pressed last: the Delete that
/// waits its turn. The first one still happens.
#[test]
fn undo_during_the_wait_takes_back_the_latest_delete_first() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let (mut studio, hold) = silent_plugins(&folder, &clap, 1, true);
        remove_first(&mut studio, false);
        studio.remove_tracks(&[2]);
        studio.history_step(false);
        assert_eq!(studio.status, "kept ‘Other’.");
        fs::remove_file(&hold).unwrap();
        until_gone(&mut studio, false);
        let ctx = egui::Context::default();
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            studio.poll_plugin_starts(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(studio.project.tracks.len(), 2, "the channel stays");
    });
    assert!(ran);
}

/// A channel can hold several plug-ins. The question says which of them did
/// not hand over its sound, and no other.
#[test]
fn the_question_names_the_plugin_that_did_not_answer() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let (mut studio, _hold) = silent_before_healthy(&folder, &clap, false);
        let name = |studio: &Studio, index: usize| {
            let bundle = &studio.project.tracks[0].live_inserts[index].bundle;
            bundle.file_stem().unwrap().to_string_lossy().into_owned()
        };
        let (silent, healthy) = (name(&studio, 0), name(&studio, 1));
        assert_ne!(silent, healthy);
        studio.remove_tracks(&[1]);
        let ctx = eg_test_context();
        let frame = |studio: &mut Studio| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                studio.poll_plugin_starts(ctx);
                studio.draw_delete_window(ctx);
            });
            let mut said = String::new();
            for shape in &output.shapes {
                if let egui::epaint::Shape::Text(text) = &shape.shape {
                    said.push_str(text.galley.text());
                    said.push('\n');
                }
            }
            said
        };
        wait_until("nothing was asked", || {
            frame(&mut studio);
            studio.delete_question_open()
        });
        frame(&mut studio);
        let said = frame(&mut studio);
        assert!(said.contains(&format!("‘{silent}’")), "{said}");
        assert!(!said.contains(&healthy), "{said}");
        studio.stop_playback();
    });
    assert!(ran);
}

/// A plug-in that crashes during the wait takes its latest sound along, so
/// Rusty asks before the removal goes on.
#[test]
fn a_crash_during_the_wait_raises_the_question() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let (mut studio, _hold) = silent_plugins(&folder, &clap, 1, false);
        remove_first(&mut studio, false);
        let runtime = studio.live_plugin_runtimes.values().next().unwrap();
        let pid = runtime.pid.load(Ordering::Relaxed);
        // SAFETY: signals the test's own child process.
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        let ctx = egui::Context::default();
        wait_until("nothing was asked", || {
            studio.poll_plugin_starts(&ctx);
            assert!(first_is_here(&studio), "gone unasked");
            studio.delete_question_open()
        });
        studio.stop_playback();
    });
    assert!(ran);
}

/// Two channels go in one Delete and come back in one Undo, each with its own
/// latest sound. A duplicated channel has the same plug-in ids as the first.
#[test]
fn several_channels_removed_during_one_wait_come_back_as_they_sounded() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let (bundle, gate) = state_gated_bundle(&folder, &clap);
        let mut plugin = insert(bundle);
        plugin.uid = 42;
        let mut studio = studio_with(vec![plugin.clone()]);
        studio.backend = Backend::Alsa;
        for id in [2, 3] {
            let mut track = Track::new(id, "Other", TrackKind::Audio);
            if id == 2 {
                track.live_inserts = vec![plugin.clone()];
            }
            studio.project.tracks.push(track);
        }
        studio.next_id = 100;
        press_play(&mut studio);
        wait_for_plugin_starts(&mut studio);
        assert!(studio.playing, "{:?}", studio.error);
        move_level(&studio, 1, 0, 0.6);
        move_level(&studio, 2, 0, 0.4);
        studio.history = ProjectHistory::new(&studio.project);
        let hold = gate.join("hold");
        fs::write(&hold, "").unwrap();
        assert!(studio.remove_tracks(&[1, 2]));
        assert_eq!(studio.project.tracks.len(), 3, "both wait");
        fs::remove_file(&hold).unwrap();
        until_gone(&mut studio, true);
        let left: Vec<_> = studio.project.tracks.iter().map(|track| track.id).collect();
        assert_eq!(left, [3]);
        studio.history_step(false);
        for (track, level) in [(0, 0.6), (1, 0.4)] {
            let insert = &studio.project.tracks[track].live_inserts[0];
            assert_level(saved_level(insert), level, "after one undo");
        }
        studio.stop_playback();
    });
    assert!(ran);
}

/// Delete, Ctrl+S, Ctrl+Z: the plug-in stays, and the save holds how it sounds
/// now, although it was still busy with the question of the Delete.
#[test]
fn a_save_after_an_undone_delete_holds_the_latest_sound() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let (mut studio, hold) = silent_plugins(&folder, &clap, 1, false);
        let path = folder.0.join("song.rusty");
        saved_song(&mut studio, &path);
        fs::remove_file(&hold).unwrap();
        move_level(&studio, 1, 0, 0.4);
        fs::write(&hold, "").unwrap();
        remove_first(&mut studio, false);
        studio.save_project(false);
        fs::remove_file(&hold).unwrap();
        studio.history_step(false);
        let ctx = egui::Context::default();
        let level = || {
            let bytes = fs::read(&path).unwrap();
            let file = daw_core::load_project_bytes(&bytes).unwrap().project;
            saved_level(&file.tracks[0].live_inserts[0])
        };
        wait_until("the save lacks the latest sound", || {
            studio.poll_plugin_starts(&ctx);
            studio.poll_save(&ctx);
            studio.save_job.is_none() && level().is_some_and(|level| (level - 0.4).abs() < 0.01)
        });
        assert!(first_is_here(&studio));
        assert!(!studio.dirty, "{:?}", studio.error);
        studio.stop_playback();
    });
    assert!(ran);
}

/// The desktop closes Rusty while a removal waits. The last autosave asks the
/// plug-in again, so the first question must be over by then.
#[test]
fn closing_during_the_wait_frees_the_plugin_for_the_last_autosave() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let (mut studio, _hold) = silent_plugins(&folder, &clap, 1, true);
        remove_first(&mut studio, false);
        let control = studio.plugin_control(1, 0).unwrap();
        assert!(control.request_state().is_err(), "it is being asked");
        studio.end_removal_wait();
        assert!(control.request_state().is_ok());
        assert!(first_is_here(&studio) && !studio.plugin_starts.removals.waiting());
    });
    assert!(ran);
}

/// The answer to a Delete in one song means nothing in the next one, even
/// where the same numbers are used.
#[test]
fn a_song_opened_during_the_wait_keeps_its_plugin() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let (mut studio, hold) = silent_plugins(&folder, &clap, 1, true);
        let next = studio.project.clone();
        remove_first(&mut studio, false);
        let path = folder.0.join("next.rusty");
        assert!(studio.install_project(path, next, HashMap::new(), Vec::new()));
        fs::remove_file(&hold).unwrap();
        let ctx = egui::Context::default();
        let until = Instant::now() + Duration::from_millis(1_500);
        while Instant::now() < until {
            studio.poll_plugin_starts(&ctx);
            assert!(first_is_here(&studio) && !studio.delete_question_open());
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    assert!(ran);
}

/// Ctrl+S right after Delete saves the song without the plug-in, and what was
/// selected during the wait stays selected.
#[test]
fn a_save_during_the_wait_follows_the_delete() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let (mut studio, hold) = silent_plugins(&folder, &clap, 1, true);
        let path = folder.0.join("song.rusty");
        saved_song(&mut studio, &path);
        remove_first(&mut studio, true);
        studio.click_track_header(2, false);
        studio.save_project(false);
        fs::remove_file(&hold).unwrap();
        until_gone(&mut studio, true);
        assert_eq!(studio.selected_track, Some(2));
        let ctx = egui::Context::default();
        wait_until("the song was never saved again", || {
            studio.poll_plugin_starts(&ctx);
            studio.poll_save(&ctx);
            let bytes = fs::read(&path).unwrap();
            let file = daw_core::load_project_bytes(&bytes).unwrap().project;
            studio.save_job.is_none() && file.tracks.iter().all(|track| track.id != 1)
        });
    });
    assert!(ran);
}

fn saved_song(studio: &mut Studio, path: &Path) {
    let hold = path.with_file_name("state-gate").join("hold");
    fs::remove_file(&hold).unwrap();
    studio.save_project_to(path.to_owned(), Some(false));
    assert!(studio.save_job.is_some(), "{:?}", studio.error);
    let ctx = egui::Context::default();
    wait_until("the song was never saved", || {
        studio.poll_save(&ctx);
        studio.save_job.is_none()
    });
    fs::write(&hold, "").unwrap();
}

/// A plug-in that does not hand over its latest sound cannot come back with
/// it. Rusty says so and asks, also with the delete warnings off for good.
#[test]
fn a_delete_that_undo_cannot_restore_asks_with_the_warnings_off() {
    for whole_channel in [false, true] {
        let ran = super::super::plugin_param_tests::with_fixture(|clap| {
            use_fake_worker();
            let folder = Folder::new();
            let mut studio = playing_pair(&folder, &clap);
            studio.set_delete_warnings(false);
            let runtime = studio
                .live_plugin_runtimes
                .values()
                .find(|runtime| runtime.uid == 42)
                .unwrap();
            let pid = runtime.pid.load(Ordering::Relaxed);
            // SAFETY: signals the test's own child process.
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            wait_until("the bridge outlived its worker", || {
                runtime.bridge.is_finished()
            });
            let ctx = eg_test_context();
            let plugin = StripDevice::Insert(TrackEffectRef::Plugin(42));
            let remove = |studio: &mut Studio| {
                if whole_channel {
                    studio.ask_to_remove_channels(vec![1]);
                } else {
                    studio.remove_devices(1, &[plugin]);
                }
                // The other plug-in on the channel does answer.
                wait_until("it never stopped waiting", || {
                    studio.poll_plugin_starts(&egui::Context::default());
                    !studio.plugin_starts.removals.waiting()
                });
            };
            let answer = |studio: &mut Studio, key: Option<egui::Key>| {
                let events = key.map(|key| egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                    events: events.into_iter().collect(),
                    ..Default::default()
                };
                let output = ctx.run(input, |ctx| studio.draw_delete_window(ctx));
                let texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                });
                texts.collect::<Vec<_>>()
            };
            let here = |studio: &Studio| {
                studio.project.tracks.len() == 2 && studio.project.tracks[0].live_inserts.len() == 2
            };

            remove(&mut studio);
            assert!(here(&studio), "nothing goes unasked");
            answer(&mut studio, None);
            let question = answer(&mut studio, None);
            assert!(
                question.iter().any(|text| text.contains("latest sound")),
                "{question:?}"
            );
            assert!(
                !question.iter().any(|text| text.contains("don't ask again")),
                "this question cannot be switched off: {question:?}"
            );
            answer(&mut studio, Some(egui::Key::Escape));
            assert!(here(&studio) && answer(&mut studio, None).is_empty());

            remove(&mut studio);
            answer(&mut studio, None);
            answer(&mut studio, Some(egui::Key::Enter));
            assert!(!here(&studio), "gone once confirmed");
            studio.stop_playback();
        });
        assert!(ran);
    }
}

#[test]
fn saving_after_stop_captures_a_parked_plugins_latest_state() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let mut studio = playing_pair(&folder, &clap);
        studio.computer_keyboard = false;
        studio.project.tracks[1].armed = false;
        move_level(&studio, 1, 0, 0.6);
        studio.stop_playback();
        assert!(studio.driver.is_none());
        assert!(studio.parked_driver.is_some());
        let file = saved_file(&mut studio, &folder);
        assert_level(
            saved_level(&file.tracks[0].live_inserts[0]),
            0.6,
            "parked worker",
        );
        assert!(!studio.has_unsaved_work(), "{:?}", studio.error);
    });
    assert!(ran);
}

fn state_gated_bundle(folder: &Folder, clap: &Path) -> (PathBuf, PathBuf) {
    use_fake_worker();
    let gate = folder.0.join("state-gate");
    fs::create_dir(&gate).unwrap();
    let worker = std::env::var("RUSTY_PLUGIN_WORKER").expect("fixture worker");
    let bundle = folder.bundle(
        "slow-state",
        &format!(
            "shift 2; RUSTY_TEST_CLAP_STATE_GATE='{}' RUSTY_TEST_CLAP_STATE_ATTEMPTS='{}' exec '{worker}' \"$mode\" '{}' \"$@\"",
            gate.display(),
            gate.join("attempts").display(),
            clap.display()
        ),
    );
    (bundle, gate)
}

#[test]
fn a_slow_native_save_does_not_consume_the_next_capture() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        let folder = Folder::new();
        let (bundle, gate) = state_gated_bundle(&folder, &clap);
        let log = gate.join("attempts");
        let mut studio = studio_with(vec![insert(bundle)]);
        studio.backend = Backend::Alsa;
        press_play(&mut studio);
        wait_for_plugin_starts(&mut studio);
        assert!(studio.playing, "{:?}", studio.error);
        move_level(&studio, 1, 0, 0.6);
        let control = studio.plugin_control(1, 0).unwrap();
        let before = fs::metadata(&log).unwrap().len();
        let hold = gate.join("hold");
        fs::write(&hold, "").unwrap();
        assert!(control.capture_state(Duration::from_millis(1_350)).is_err());
        assert!(
            gate.join("entered").is_file(),
            "the worker started the first save"
        );
        fs::remove_file(hold).unwrap();
        // This call may be waiting while the first answer arrives. It must
        // get a separate capture from the same worker.
        let result = control.capture_state(Duration::from_secs(3)).unwrap();
        let level = (f64::from_le_bytes(result[..8].try_into().unwrap()) + 1.0) / 2.0;
        assert_level(Some(level), 0.6, "follow-up capture");
        assert_eq!(fs::metadata(log).unwrap().len(), before + 2);

        // The same worker now holds its reply while a Session take ends.
        // The window must be able to finish the take before we release it.
        let telemetry = Arc::clone(studio.current_audio_driver().unwrap().telemetry());
        studio.session_performance = Some(SessionPerformanceCapture {
            ticket: 1,
            telemetry,
            graph_swaps: 0,
            awaiting_fresh_graph: false,
            interrupted_end: None,
            tracks: Vec::new(),
            mix: None,
            ending: false,
            return_to_arrangement: false,
            failure: None,
        });
        fs::remove_file(gate.join("entered")).unwrap();
        fs::write(gate.join("hold"), "").unwrap();
        studio.drop_all_drivers();
        let ctx = egui::Context::default();
        assert!(studio.session_performance.is_none());
        wait_until("the closing request never reached the plug-in", || {
            gate.join("entered").is_file()
        });
        assert!(
            !studio.poll_closing_plugins(&ctx),
            "teardown must not wait for the state deadline"
        );
        fs::remove_file(gate.join("hold")).unwrap();
        wait_until("the preset never reached the project", || {
            studio.poll_closing_plugins(&ctx)
        });
        assert_level(
            project_level(&studio.project),
            0.6,
            "unannounced preset on closing during a take",
        );
        studio.stop_playback();
    });
    assert!(ran);
}

#[test]
fn a_save_names_the_plugin_whose_state_it_could_not_read() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let mut studio = playing_pair(&folder, &clap);
        let runtime = studio
            .live_plugin_runtimes
            .values()
            .find(|runtime| runtime.uid == 42)
            .unwrap();
        let pid = runtime.pid.load(Ordering::Relaxed);
        // SAFETY: signals the test's own child process.
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        wait_until("the bridge outlived its worker", || {
            runtime.bridge.is_finished()
        });
        let file = saved_file(&mut studio, &folder);
        let other = saved_level(&file.tracks[0].live_inserts[1]);
        assert_level(other, 0.2, "the other");
        assert!(studio.dirty, "a lost state was called saved");
        let error = studio.error.as_deref().unwrap();
        assert!(error.contains("pair on Audio"), "{error}");
        studio.stop_playback();
    });
    assert!(ran);
}

#[test]
fn a_plugin_that_keeps_no_state_leaves_a_saved_song_saved_with_its_values() {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let worker = std::env::var("RUSTY_PLUGIN_WORKER").expect("fixture worker");
        let bundle = folder.bundle(
            "stateless",
            &format!(
                "shift 2; RUSTY_TEST_CLAP_NO_STATE=1 exec '{worker}' \"$mode\" '{}' \"$@\"",
                clap.display()
            ),
        );
        let mut plugin = insert(bundle);
        plugin.uid = 42;
        let mut studio = studio_with(vec![plugin]);
        studio.backend = Backend::Alsa;
        press_play(&mut studio);
        wait_for_plugin_starts(&mut studio);
        assert!(studio.playing, "{:?}", studio.error);
        let control = studio.plugin_control(1, 0).expect("a live plug-in");
        control.set_param(7, 0.9);
        studio.wait_for_param_echo(&control);
        for _ in 0..2 {
            let file = saved_file(&mut studio, &folder);
            assert_eq!(file.tracks[0].live_inserts[0].state, None);
            assert_file_keeps(&file, 0.9);
            assert!(!studio.has_unsaved_work(), "{:?}", studio.error);
        }
        studio.stop_playback();
    });
    assert!(ran);
}

/// End the engine as a crash does: the stream is dead, its plug-ins still run.
fn lose_engine(studio: &mut Studio) {
    let driver = studio.current_audio_driver().expect("an open stream");
    let health = &driver.telemetry().health;
    health.engine_lost.store(true, Ordering::Release);
    let ctx = egui::Context::default();
    studio.poll_audio_health(&ctx);
    assert!(studio.current_audio_driver().is_none());
    wait_until("the closing preset was not returned", || {
        studio.poll_audio_health(&ctx);
        studio.plugin_starts.closing.is_none()
    });
    let error = studio.error.as_deref().unwrap_or_default();
    assert!(error.contains("the audio engine stopped"), "{error}");
}

/// Play, move a knob to 0.3, then load a preset in the plug-in's window that
/// sets it to 0.9. Only the running plug-in knows about the preset.
fn load_a_preset(studio: &mut Studio, folder: &Folder, announced: bool) {
    press_play(studio);
    folder.release();
    wait_for_plugin_starts(studio);
    assert!(studio.playing, "{:?}", studio.error);
    let control = &studio.live_plugin_runtimes.values().next().unwrap().control;
    control.set_param(7, 0.9);
    wait_until("the plug-in never took the value", || {
        (worker_level(control) - 0.9).abs() < 0.01
    });
    control.mark_param_touched(
        7,
        &[daw_engine::plugin_params::PluginParamValue {
            id: 7,
            value: 0.3,
            text: String::new(),
        }],
    );
    if announced {
        control.mark_state_dirty();
    }
    assert_level(project_level(&studio.project), 0.2, "before");
    fs::write(folder.hold(), "").unwrap();
}

#[test]
fn a_lost_engine_keeps_a_preset_that_only_the_plugin_knows() {
    for (place, announced, stopped) in [
        (Place::Channel, true, false),
        (Place::Channel, false, false),
        (Place::Channel, true, true),
        (Place::Rack, true, false),
        (Place::Rack, false, true),
    ] {
        with_stopped(place, |studio, folder| {
            load_a_preset(studio, folder, announced);
            if stopped {
                studio.stop_playback();
            }
            studio.dirty = false;
            lose_engine(studio);
            assert_level(project_level(&studio.project), 0.9, "after the loss");
            assert!(studio.dirty, "the file does not have the preset");
            // Editing, undo and saving go on without an engine.
            note_history(studio);
            studio.project.tracks[0].name = "Renamed".into();
            note_history(studio);
            studio.history_step(false);
            assert_ne!(studio.project.tracks[0].name, "Renamed");
            let file = saved_file(studio, folder);
            assert_level(project_level(&file), 0.9, "the file");
            assert_file_keeps(&file, 0.9);
            plays_at(studio, folder, 0.9);
        });
    }
}

#[test]
fn restarting_audio_keeps_a_preset_that_only_the_plugin_knows() {
    with_stopped(Place::Channel, |studio, folder| {
        load_a_preset(studio, folder, true);
        studio.restart_audio();
        let ctx = egui::Context::default();
        wait_until("restart did not keep the preset", || {
            studio.poll_closing_plugins(&ctx)
        });
        assert_level(project_level(&studio.project), 0.9, "after the restart");
        folder.release();
        wait_for_plugin_starts(studio);
    });
}

#[test]
fn bypass_while_closing_keeps_the_new_preset_without_reenabling_the_insert() {
    with_stopped(Place::Channel, |studio, folder| {
        load_a_preset(studio, folder, false);
        studio.drop_all_drivers();
        studio.project.tracks[0].live_inserts[0].enabled = false;
        let ctx = egui::Context::default();
        wait_until("the closing preset never arrived", || {
            studio.poll_closing_plugins(&ctx)
        });
        assert!(!studio.project.tracks[0].live_inserts[0].enabled);
        let file = saved_file(studio, folder);
        assert_level(
            project_level(&file),
            0.9,
            "bypassed preset in the saved file",
        );
        folder.release();
    });
}

#[test]
fn session_replay_checks_permission_after_the_closing_reply() {
    super::super::plugin_param_tests::with_required_fixture(|clap| {
        for revoke in [true, false] {
            let folder = Folder::new();
            let (bundle, gate) = state_gated_bundle(&folder, &clap);
            let mut studio = studio_with(Vec::new());
            studio.backend = Backend::Alsa;
            studio.start_monitor_driver();
            assert!(studio.driver.is_some(), "{:?}", studio.error);
            studio.plugin_manager.folders = Some(Vec::new());
            let key = PluginManager::key(&bundle);
            studio.plugin_manager.allowed.insert(key.clone());
            assert!(studio.plugin_manager.blocked_reason(&bundle).is_none());
            let mut plugin = insert(bundle);
            plugin.uid = 42;
            let (effect, control, mut runtime) = prepare_live_clap(&plugin, 48_000).unwrap();
            effect.mark_session_automation();
            runtime.track = 1;
            runtime.state_announced();
            studio.live_plugin_controls.insert((1, 42), 42);
            studio.live_plugin_runtimes.insert(42, runtime);
            studio.project.tracks[0].live_inserts.push(plugin);
            assert!(control.set_param(7, 0.7));
            fs::write(gate.join("hold"), "").unwrap();
            studio.drop_all_drivers();
            drop(effect);
            wait_until("state not requested", || gate.join("entered").is_file());
            if revoke {
                studio.plugin_manager.allowed.remove(&key);
            }
            fs::remove_file(gate.join("hold")).unwrap();
            let ctx = egui::Context::default();
            wait_until("Session capture never finished", || {
                studio.poll_closing_plugins(&ctx)
            });
            if revoke {
                assert_eq!(folder.pids().len(), 1, "no new process after revocation");
                let reason = studio.plugin_manager.blocked_reason(&key).unwrap();
                assert!(
                    studio
                        .audio_health
                        .unkept_plugins
                        .iter()
                        .any(|message| message.contains(reason)),
                    "{:?}",
                    studio.audio_health.unkept_plugins
                );
                assert!(project_level(&studio.project).is_none());
            } else {
                assert_eq!(
                    folder.pids().len(),
                    2,
                    "{:?}",
                    studio.audio_health.unkept_plugins
                );
                assert_level(
                    project_level(&studio.project),
                    0.7,
                    "permitted Session replay",
                );
            }
        }
    });
}

#[test]
fn the_first_held_chord_after_engine_loss_follows_the_pending_monitor() {
    super::super::plugin_param_tests::with_required_fixture(|clap| {
        for change_track in [false, true] {
            let folder = Folder::new();
            let (bundle, gate) = state_gated_bundle(&folder, &clap);
            let mut studio = studio_with(vec![insert(bundle)]);
            studio.backend = Backend::Alsa;
            studio.computer_keyboard = true;
            for id in [2, 3] {
                studio
                    .project
                    .tracks
                    .push(Track::new(id, "Keys", TrackKind::Midi));
            }
            studio.next_id = 4;
            studio.selected_track = Some(2);
            press_play(&mut studio);
            wait_for_plugin_starts(&mut studio);
            let old = Arc::clone(studio.current_audio_driver().unwrap().telemetry());
            fs::write(gate.join("hold"), "").unwrap();
            old.health.engine_lost.store(true, Ordering::Release);
            let ctx = eg_test_context();
            let keys = [studio.computer_key_map[0], studio.computer_key_map[2]];
            let event = |key, pressed| egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            let frame = |studio: &mut Studio, events| {
                let _ = ctx.run(
                    egui::RawInput {
                        focused: true,
                        events,
                        ..Default::default()
                    },
                    |_| {},
                );
                studio.computer_keyboard_input(&ctx);
            };
            frame(&mut studio, keys.map(|key| event(key, true)).into());
            wait_until("the lost stream never requested its preset", || {
                gate.join("entered").is_file()
            });
            assert!(studio.computer_keyboard_held.is_empty());
            if change_track {
                studio.selected_track = Some(3);
            }
            frame(&mut studio, vec![event(keys[1], false)]);
            fs::remove_file(gate.join("hold")).unwrap();
            wait_until("monitor did not start", || {
                studio.poll_plugin_starts(&ctx);
                studio.driver.is_some()
            });
            assert!(!Arc::ptr_eq(
                &old,
                studio.driver.as_ref().unwrap().telemetry()
            ));
            assert_eq!(
                studio.computer_keyboard_held.contains_key(&keys[0]),
                !change_track
            );
            assert!(!studio.computer_keyboard_held.contains_key(&keys[1]));
            assert_eq!(studio.midi_held.len(), usize::from(!change_track));
            frame(&mut studio, vec![event(keys[0], false)]);
            assert!(studio.midi_held.is_empty());
        }
    });
}
#[test]
fn new_project_waits_for_the_retiring_preset_before_offering_save() {
    with_stopped(Place::Channel, |studio, folder| {
        let path = folder.0.join("song.rusty");
        studio.start_save(path.clone());
        studio.wait_for_save();
        load_a_preset(studio, folder, true);
        studio.drop_all_drivers();
        studio.dirty = false;
        assert!(studio.plugin_starts.closing.is_some());
        studio.new_project_request(NewProjectTarget::Blank);
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            studio.new_project_window(ctx)
        });
        assert_eq!(studio.new_project_prompt, Some(NewProjectTarget::Blank));
        assert!(studio.save_job.is_none());
        folder.release();
        wait_until("the closing preset was not returned", || {
            studio.poll_closing_plugins(&ctx)
        });
        studio.save_before_new_project();
        studio.wait_for_save();
        let file = daw_core::load_project_bytes(&fs::read(path).unwrap())
            .unwrap()
            .project;
        assert_level(project_level(&file), 0.9, "the saved preset");
        assert!(studio.project.tracks.is_empty(), "{:?}", studio.error);
    });
}

#[test]
fn closing_presets_do_not_overwrite_a_newer_edit() {
    with_stopped(Place::Channel, |studio, folder| {
        load_a_preset(studio, folder, false);
        studio.drop_all_drivers();
        assert!(studio.plugin_starts.closing.is_some());
        studio.project.tracks[0].live_inserts[0].state = None;
        let ctx = egui::Context::default();
        wait_until("the retired bridge did not finish", || {
            studio.poll_closing_plugins(&ctx)
        });
        assert!(studio.project.tracks[0].live_inserts[0].state.is_none());
        folder.release();
    });
}

#[test]
fn a_lost_engine_names_a_plugin_whose_sound_could_not_be_kept() {
    with_stopped(Place::Channel, |studio, folder| {
        load_a_preset(studio, folder, true);
        // SAFETY: signals the test's own child process.
        unsafe { libc::kill(*folder.pids().last().unwrap() as i32, libc::SIGKILL) };
        wait_until("the plug-in never ended", || {
            let runtime = studio.live_plugin_runtimes.values().next().unwrap();
            runtime.bridge.is_finished()
        });
        lose_engine(studio);
        assert_level(project_level(&studio.project), 0.2, "the state before");
        let error = studio.error.as_deref().unwrap_or_default();
        assert!(error.contains("kept previous plug-in state"), "{error}");
        folder.release();
    });
}

/// The desktop closes Rusty while a plug-in hands over its last preset, and a
/// save waits for that. The file still gets it.
#[test]
fn a_forced_close_makes_the_save_that_waits_for_a_closing_plugin() {
    with_stopped(Place::Channel, |studio, folder| {
        let path = folder.0.join("song.rusty");
        studio.start_save(path.clone());
        studio.wait_for_save();
        load_a_preset(studio, folder, true);
        studio.drop_all_drivers();
        assert!(studio.plugin_starts.closing.is_some());
        studio.save_project(false);
        assert!(studio.save_waits() && studio.save_job.is_none());
        folder.release();
        studio.finish_saves();
        let bytes = fs::read(&path).unwrap();
        let file = daw_core::load_project_bytes(&bytes).unwrap().project;
        assert_level(project_level(&file), 0.9, "the last preset");
    });
}

#[path = "studio_plugin_ask_tests.rs"]
mod plugin_ask_tests;
