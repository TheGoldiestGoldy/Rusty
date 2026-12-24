// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use std::path::Path;

/// Point this thread's plug-in starts at the fake worker.
fn use_fake_worker() {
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
    assert!(!studio.playing && studio.recorder.is_none() && studio.midi_take.is_none());
    // A monitor refresh does not replace the take the user asked for.
    studio.start_monitor_driver();
    assert!(studio.plugin_starts.pending() == Some(StartRequest::Record));
    wait_until("the worker never started", || folder.pids().len() == 1);
    studio.toggle_recording();
    assert!(studio.plugin_starts.pending().is_none());
    assert_eq!(studio.status, "recording not started");
    assert_no_child_left(&folder, 1);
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
    let mut chain = daw_core::device_rack::RackChain::new(11);
    chain
        .devices
        .push(RackDevice::Plugin(Box::new(quick("rack"))));
    racked.racks.push(DeviceRack {
        uid: 10,
        kind: RackKind::Audio,
        selector: 0,
        chains: vec![chain],
        macros: Default::default(),
    });
    racked.device_chain = Some(daw_core::TrackDeviceChain {
        effects: vec![TrackEffectRef::Rack(10)],
        ..Default::default()
    });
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
