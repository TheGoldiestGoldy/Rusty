// SPDX-License-Identifier: GPL-3.0-or-later
//! Plug-in lifecycles through the app's own bridge: load and unload, the
//! largest state, the editor window, a crash and what follows it.
//!
//! The test CLAP plays its saved Level as a constant, and the input is
//! another constant. Each block then shows whether it is the plug-in's audio
//! ("wet"), the delayed input ("dry") or something that must never play.

use super::*;
use daw_engine::realtime::{self, PriorityStatus};
use std::path::Path;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, BUTTON_PRESS_EVENT, ButtonPressEvent, ClientMessageEvent, ConnectionExt, EventMask,
    MapState,
};

const RATE: u32 = 48_000;
const WET: f32 = 0.25;
const DRY: f32 = 0.75;
const LEVEL: u32 = 7;
const MODE: u32 = 21;

/// What a stretch of playback was made of, in blocks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Heard {
    wet: u64,
    dry: u64,
    other: u64,
    /// Blocks the effect counted as missed: late, substituted or dropped.
    missed: u64,
}

impl std::ops::AddAssign for Heard {
    fn add_assign(&mut self, more: Self) {
        self.wet += more.wet;
        self.dry += more.dry;
        self.other += more.other;
        self.missed += more.missed;
    }
}

/// Play one block. `is_wet` judges a frame that is not the input.
fn play_block(effect: &mut LivePluginEffect, is_wet: impl Fn(StereoFrame) -> bool) -> Heard {
    let missed = effect.missed_counter();
    let before = missed.load(Ordering::Relaxed);
    let (mut wet, mut dry) = (0, 0);
    for _ in 0..LIVE_BLOCK {
        let out = effect.process(StereoFrame {
            left: DRY,
            right: DRY,
        });
        if out.left == DRY && out.right == DRY {
            dry += 1;
        } else if is_wet(out) {
            wet += 1;
        }
    }
    Heard {
        wet: u64::from(wet == LIVE_BLOCK),
        dry: u64::from(dry == LIVE_BLOCK),
        other: u64::from(wet != LIVE_BLOCK && dry != LIVE_BLOCK),
        missed: missed.load(Ordering::Relaxed) - before,
    }
}

/// A running worker of the test CLAP.
struct Rig {
    effect: LivePluginEffect,
    control: LivePluginControl,
    runtime: LivePluginRuntime,
}

impl Rig {
    /// Start a worker and play until its audio arrives without a break.
    fn start(insert: &ClapLiveInsert, force_pipe: bool) -> Self {
        let (mut effect, control, runtime) =
            prepare_live_plugin_with_transport(insert, RATE, false, false, force_pipe, false)
                .unwrap();
        // The bridge is the live one, but each block waits for its reply. A
        // dry block then means a lost reply or a dead worker. How late replies
        // are can't be judged here: the bridge shares its memory allocator with
        // every other test of this process and has waited 60 ms for it.
        // `measure_a_lifecycle_at_the_devices_pace` counts late blocks.
        effect.enable_offline_wait();
        let mut rig = Self {
            effect,
            control,
            runtime,
        };
        let mut in_a_row = 0;
        rig.play_until("the plug-in's audio", |_, last| {
            in_a_row = if last.wet == 1 { in_a_row + 1 } else { 0 };
            in_a_row == 8
        });
        rig
    }

    /// One block, then about as long as it lasts. The bridge then also runs
    /// dry between blocks and carries its control messages there.
    fn play(&mut self) -> Heard {
        let heard = play_block(&mut self.effect, |out| out.left == WET && out.right == WET);
        std::thread::sleep(Duration::from_millis(3));
        heard
    }

    fn play_until(
        &mut self,
        what: &str,
        mut done: impl FnMut(&LivePluginControl, Heard) -> bool,
    ) -> Heard {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut heard = Heard::default();
        loop {
            let last = self.play();
            heard += last;
            if done(&self.control, last) {
                return heard;
            }
            assert!(Instant::now() < deadline, "no sign of {what}: {heard:?}");
        }
    }

    /// Save the state `times` times while audio plays.
    fn save(&mut self, times: usize) -> (Vec<Result<Vec<u8>, String>>, Heard) {
        let control = self.control.clone();
        std::thread::scope(|scope| {
            let saves = scope.spawn(move || {
                (0..times)
                    .map(|_| control.capture_state(STATE_TIMEOUT))
                    .collect()
            });
            let heard = self.play_until("the saved state", |_, _| saves.is_finished());
            (saves.join().unwrap(), heard)
        })
    }

    fn pid(&self) -> u32 {
        self.runtime.pid.load(Ordering::Relaxed)
    }

    /// Unload, and check that the worker process went too.
    fn stop(self) {
        let pid = self.pid();
        drop(self.effect);
        self.runtime.bridge.join().unwrap();
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    }
}

/// The test CLAP's state: Level is [`WET`], then `mode`, then opaque bytes.
fn wet_state(mode: f64, opaque: &[u8]) -> Vec<u8> {
    let level = f64::from(WET);
    let mut state = [level, -level, mode].map(f64::to_le_bytes).concat();
    state.extend_from_slice(opaque);
    state
}

fn insert_with(clap: PathBuf, state: &[u8]) -> ClapLiveInsert {
    let mut insert = super::plugin_param_tests::fixture_insert(clap);
    insert.uid = 42;
    insert.state = Some(
        daw_core::plugin_state::PluginStateBlob::from_bytes(
            FORMAT_CLAP,
            insert.class_id.clone(),
            RATE,
            state,
        )
        .unwrap(),
    );
    insert
}

/// Nothing but the plug-in's own audio, without a lost block.
#[track_caller]
fn assert_only_wet(heard: Heard, what: &str) {
    assert!(heard.wet > 0, "{what}: {heard:?}");
    assert_eq!(
        (heard.dry, heard.other, heard.missed),
        (0, 0, 0),
        "{what}: {heard:?}"
    );
}

/// The X server that only the tests use. `None` on a person's desktop.
struct Screen {
    conn: x11rb::rust_connection::RustConnection,
    root: u32,
}

impl Screen {
    fn private() -> Option<Self> {
        if std::env::var_os("RUSTY_EDITOR_TEST_USE_DISPLAY").is_none() {
            eprintln!("skipped: run scripts/test-local.py for a private X server");
            return None;
        }
        let (conn, screen) = x11rb::connect(None).expect("the private X server");
        let root = conn.setup().roots[screen].root;
        Some(Self { conn, root })
    }

    fn children(&self, window: u32) -> Vec<u32> {
        let tree = self.conn.query_tree(window).unwrap().reply();
        tree.map_or_else(|_| Vec::new(), |tree| tree.children)
    }

    /// The visible editor window titled `title`.
    fn editor(&self, title: &str) -> Option<u32> {
        self.children(self.root)
            .into_iter()
            .find(|&window| self.is_editor(window, title).unwrap_or(false))
    }

    /// `None` when the window went away meanwhile.
    fn is_editor(&self, window: u32, title: &str) -> Option<bool> {
        let name = self
            .conn
            .get_property(false, window, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 256)
            .ok()?
            .reply()
            .ok()?;
        let attributes = self.conn.get_window_attributes(window).ok()?.reply().ok()?;
        Some(name.value == title.as_bytes() && attributes.map_state == MapState::VIEWABLE)
    }

    fn send(&self, window: u32, event: impl Into<[u8; 32]>) {
        self.conn
            .send_event(false, window, EventMask::NO_EVENT, event)
            .unwrap()
            .check()
            .unwrap();
    }

    /// Press the mouse in the plug-in's window.
    fn press(&self, window: u32) {
        self.send(
            window,
            ButtonPressEvent {
                response_type: BUTTON_PRESS_EVENT,
                detail: 1,
                sequence: 0,
                time: 0,
                root: self.root,
                event: window,
                child: 0,
                root_x: 1,
                root_y: 1,
                event_x: 1,
                event_y: 1,
                state: 0_u16.into(),
                same_screen: true,
            },
        );
    }

    /// What a desktop sends when someone clicks the window's close button.
    fn click_close(&self, window: u32) {
        let atom = |name: &[u8]| {
            let request = self.conn.intern_atom(false, name).unwrap();
            request.reply().unwrap().atom
        };
        let close = [atom(b"WM_DELETE_WINDOW"), 0, 0, 0, 0];
        self.send(
            window,
            ClientMessageEvent::new(32, window, atom(b"WM_PROTOCOLS"), close),
        );
    }
}

#[test]
fn twenty_loads_and_unloads_bring_back_the_state_and_only_wet_audio() {
    super::plugin_param_tests::with_required_fixture(|clap| {
        // Each worker continues from what the one before it saved.
        let first = wet_state(0.0, b"opaque bytes of the plug-in");
        let mut state = first.clone();
        for cycle in 0..20 {
            let mut rig = Rig::start(&insert_with(clap.clone(), &state), cycle % 2 == 1);
            let (mut saves, heard) = rig.save(1);
            assert_only_wet(heard, &format!("cycle {cycle}"));
            state = saves.remove(0).unwrap();
            assert_eq!(state, first, "cycle {cycle}");
            rig.stop();
        }
    });
}

#[test]
fn the_largest_state_crosses_both_bridges_while_the_audio_stays_wet() {
    let opaque: Vec<u8> = (0..daw_engine::live_plugin::MAX_PLUGIN_STATE_BYTES - 24)
        .map(|at| (at % 251) as u8)
        .collect();
    let largest = wet_state(0.0, &opaque);
    super::plugin_param_tests::with_required_fixture(|clap| {
        for force_pipe in [false, true] {
            let mut rig = Rig::start(&insert_with(clap.clone(), &largest), force_pipe);
            let pid = rig.pid();
            let (saves, heard) = rig.save(10);
            assert_only_wet(heard, &format!("ten saves, pipe={force_pipe}"));
            for state in saves {
                assert!(state.unwrap() == largest, "the state changed on its way");
            }

            // Mode 3 saves one byte more than a project may hold.
            assert!(rig.control.set_param(MODE, 1.0));
            let mut heard = rig.play_until("mode 3", |control, _| {
                control
                    .with_params(|table| table.get(MODE).is_some_and(|mode| mode.value == 1.0))
                    .unwrap()
            });
            let (saves, more) = rig.save(1);
            heard += more;
            assert!(saves[0].is_err(), "a state over the limit was accepted");
            // The refusal costs neither audio nor the next save.
            assert!(rig.control.set_param(MODE, 0.0));
            heard += rig.play_until("mode 0", |control, _| {
                control
                    .with_params(|table| table.get(MODE).is_some_and(|mode| mode.value == 0.0))
                    .unwrap()
            });
            let (mut saves, more) = rig.save(1);
            heard += more;
            assert!(saves.remove(0).unwrap() == largest);
            assert_only_wet(heard, &format!("a refused save, pipe={force_pipe}"));
            assert_eq!(rig.pid(), pid);
            rig.stop();
        }
    });
}

#[test]
fn a_state_the_plugin_refuses_is_an_error_and_an_empty_one_is_no_state() {
    super::plugin_param_tests::with_required_fixture(|clap| {
        let whole = wet_state(0.0, &[]);
        for force_pipe in [false, true] {
            let start = |state: &[u8]| {
                let insert = insert_with(clap.clone(), state);
                prepare_live_plugin_with_transport(&insert, RATE, false, false, force_pipe, false)
            };
            let Err(refused) = start(&whole[..23]) else {
                panic!("a cut-off state was accepted, and a save would replace it");
            };
            assert!(refused.message.contains("could not be activated"));
            assert_eq!(refused.worker_crash, None, "refusing a state is no crash");

            let (effect, control, runtime) = start(&[]).unwrap();
            let state = control.capture_state(STATE_TIMEOUT).unwrap();
            assert_eq!(state, [0; 24], "the plug-in's own defaults");
            drop(effect);
            runtime.bridge.join().unwrap();
            // Neither start spoils the next one.
            Rig::start(&insert_with(clap.clone(), &whole), force_pipe).stop();
        }
    });
}

#[test]
fn twenty_editor_cycles_and_a_crash_reach_the_audio_only_as_dry_blocks() {
    let Some(screen) = Screen::private() else {
        return;
    };
    super::plugin_param_tests::with_required_fixture(|clap| {
        for force_pipe in [false, true] {
            let title = format!("Lifecycle pipe={force_pipe}");
            let mut rig = Rig::start(
                &insert_with(clap.clone(), &wet_state(0.0, b"kept")),
                force_pipe,
            );
            let pid = rig.pid();
            let mut heard = Heard::default();
            for cycle in 0..20 {
                rig.control.open_editor(title.as_str());
                heard += rig.play_until("an open editor", |control, _| {
                    control.editor_state() == EditorState::Open
                });
                let window = screen.editor(&title).expect("a visible editor");
                assert_eq!(screen.children(window).len(), 1, "the plug-in's window");
                // By the card's button and by the desktop's in turn.
                if cycle % 2 == 0 {
                    rig.control.close_editor();
                } else {
                    screen.click_close(window);
                }
                heard += rig.play_until("a closed editor", |control, _| {
                    control.editor_state() == EditorState::Closed
                });
                heard += rig.play_until("no window", |_, _| screen.editor(&title).is_none());
            }
            eprintln!("20 editor cycles, pipe={force_pipe}: {heard:?}");
            assert_only_wet(heard, &format!("20 editor cycles, pipe={force_pipe}"));
            assert_eq!(rig.pid(), pid);
            let (mut saves, _) = rig.save(1);
            let saved = saves.remove(0).unwrap();

            rig.control.open_editor(title.as_str());
            rig.play_until("an open editor", |control, _| {
                control.editor_state() == EditorState::Open
            });
            // SAFETY: this signals only the worker process that this test started.
            assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
            let heard = rig.play_until("the dry input", |control, last| {
                control.editor_state() == EditorState::Closed && last.dry == 1
            });
            assert_eq!(heard.other, 0, "neither wet nor dry: {heard:?}");
            assert!(heard.missed > 0, "a dead worker's blocks are counted");
            rig.play_until("no window", |_, _| screen.editor(&title).is_none());
            let failure = rig.runtime.failure.get().cloned().unwrap_or_default();
            assert!(failure.contains("worker exited"), "{failure:?}");
            rig.stop();

            // The same insert starts again with its sound and its editor.
            let mut rig = Rig::start(&insert_with(clap.clone(), &saved), force_pipe);
            assert_ne!(rig.pid(), pid);
            rig.control.open_editor(title.as_str());
            let heard = rig.play_until("an open editor", |control, _| {
                control.editor_state() == EditorState::Open
            });
            assert_only_wet(heard, "after the crash");
            assert!(screen.editor(&title).is_some());
            rig.stop();
        }
    });
}

/// Open the editor of `insert` in a studio, `touch` the plug-in there, and
/// give the lane that the track menu's "+ automation" then adds. `touch`
/// gets the window's title and what was touched last when the editor opened.
fn lane_after_a_touch(
    insert: &ClapLiveInsert,
    force_pipe: bool,
    touch: impl FnOnce(&str, Option<u32>),
) -> AutomationTarget {
    let title = format!("Touch {:?} pipe={force_pipe}", insert.class_id);
    let mut studio = Studio::with_project(RATE, Studio::empty_project());
    let mut track = Track::new(1, "Audio", TrackKind::Audio);
    track.live_inserts.push(insert.clone());
    studio.project.tracks.push(track);
    let (mut effect, control, mut runtime) =
        prepare_live_plugin_with_transport(insert, RATE, false, false, force_pipe, false).unwrap();
    runtime.track = 1;
    studio.live_plugin_controls.insert((1, insert.uid), 9);
    studio.live_plugin_runtimes.insert(9, runtime);

    let touched = |studio: &Studio| studio.project.tracks[0].live_inserts[0].last_touched;
    let mut play_until = |studio: &mut Studio, done: &dyn Fn(&Studio) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(studio) {
            assert!(Instant::now() < deadline, "{title}");
            play_block(&mut effect, |_| true);
            std::thread::sleep(Duration::from_millis(10));
            studio.poll_native_plugin_edits();
        }
    };
    control.open_editor(title.as_str());
    play_until(&mut studio, &|_| {
        control.editor_state() == EditorState::Open
    });
    touch(&title, touched(&studio));
    play_until(&mut studio, &|studio| touched(studio).is_some());
    studio.add_last_touched_automation(1);

    drop(effect);
    for (_, runtime) in studio.live_plugin_runtimes.drain() {
        runtime.bridge.join().unwrap();
    }
    studio.project.tracks[0].automation[0].target
}

#[test]
fn a_press_in_the_plugins_window_picks_its_parameter_for_automation() {
    let Some(screen) = Screen::private() else {
        return;
    };
    super::plugin_param_tests::with_required_fixture(|clap| {
        let insert = insert_with(clap, &wet_state(0.0, &[]));
        for force_pipe in [false, true] {
            let lane = lane_after_a_touch(&insert, force_pipe, |title, before| {
                assert_eq!(before, None, "opening the editor is no touch");
                screen.press(screen.children(screen.editor(title).unwrap())[0]);
            });
            let expected = AutomationTarget::PluginParam {
                insert_uid: insert.uid,
                param_id: LEVEL,
            };
            assert_eq!(lane, expected);
        }
    });
}

/// The VST3 fixture's editor begins an edit of parameter 0 as it opens.
#[test]
#[ignore = "requires the VST3 fixture with RUSTY_VST3_TEST_FEEDBACK and _GATE, and a private X server"]
fn a_vst3_editors_edit_picks_its_parameter_for_automation() {
    // Without a gate folder the fixture refuses to open its editor.
    for name in ["RUSTY_VST3_TEST_FEEDBACK", "RUSTY_VST3_TEST_GATE"] {
        assert!(std::env::var_os(name).is_some(), "{name} is not set");
    }
    let _screen = Screen::private().expect("a private X server");
    let ran = super::plugin_param_tests::with_fixture(|_| {
        let bundle = std::env::var_os("RUSTY_TEST_VST3_BUNDLE").expect("VST3 fixture bundle");
        let mut insert = super::plugin_param_tests::fixture_insert(bundle.into());
        insert.uid = 42;
        insert.class_id.clear();
        for force_pipe in [false, true] {
            let lane = lane_after_a_touch(&insert, force_pipe, |_, _| {});
            let expected = AutomationTarget::PluginParam {
                insert_uid: insert.uid,
                param_id: 0,
            };
            assert_eq!(lane, expected);
        }
    });
    assert!(ran, "the plug-in worker must be built");
}

fn is_real_time(tid: i32) -> bool {
    matches!(
        realtime::query_thread_scheduler(tid),
        PriorityStatus::AlreadyRealtime { .. }
    )
}

/// The thread of worker `pid` whose name starts with `prefix`.
fn thread_of(pid: u32, prefix: &str) -> i32 {
    fs::read_dir(format!("/proc/{pid}/task"))
        .unwrap()
        .flatten()
        .find(|task| {
            fs::read_to_string(task.path().join("comm")).is_ok_and(|name| name.starts_with(prefix))
        })
        .and_then(|task| task.file_name().to_str()?.parse().ok())
        .expect("the worker's audio thread")
}

/// The bridge thread: the one of this process that started worker `pid`.
fn bridge_of(pid: u32) -> i32 {
    fs::read_dir("/proc/self/task")
        .unwrap()
        .flatten()
        .find(|task| {
            fs::read_to_string(task.path().join("children"))
                .is_ok_and(|all| all.split_whitespace().any(|id| id.parse() == Ok(pid)))
        })
        .and_then(|task| task.file_name().to_str()?.parse().ok())
        .expect("the thread that started the worker")
}

/// Whether this account may use real-time priority at all. CI grants it and
/// sets `RUSTY_REQUIRE_RT_TEST`, so the tests cannot pass there by returning.
fn may_use_real_time() -> bool {
    let allowed = std::thread::spawn(|| {
        let tid = realtime::current_kernel_tid();
        realtime::request_realtime_for_tid(tid, realtime::DEFAULT_RT_PRIORITY);
        is_real_time(tid)
    })
    .join()
    .unwrap();
    assert!(
        allowed || std::env::var_os("RUSTY_REQUIRE_RT_TEST").is_none(),
        "real-time priority is required for this test"
    );
    if !allowed {
        eprintln!("skipped: this account may not use real-time priority");
    }
    allowed
}

/// Start `insert`'s worker and check which of its threads are real-time.
fn assert_priorities(insert: &ClapLiveInsert, offline: bool, force_pipe: bool) {
    let (effect, control, runtime) =
        prepare_live_plugin_with_transport(insert, RATE, false, offline, force_pipe, false)
            .unwrap();
    // Its answer comes from the running bridge loop.
    control.capture_state(STATE_TIMEOUT).unwrap();
    let pid = runtime.pid.load(Ordering::Relaxed);
    let what = format!("{:?} offline={offline} pipe={force_pipe}", insert.bundle);
    assert_eq!(is_real_time(bridge_of(pid)), !offline, "bridge of {what}");
    // CLAP and VST3 workers have a separate audio thread and see to it
    // themselves. An LV2 worker plays on its main thread.
    let audio = match insert.bundle.extension().and_then(|kind| kind.to_str()) {
        Some("lv2") => pid as i32,
        Some("vst3") => thread_of(pid, "rusty-vst3-audi"),
        _ => thread_of(pid, "rusty-clap-audi"),
    };
    assert_eq!(is_real_time(audio), !offline, "worker of {what}");
    // Rusty raises an LV2 worker from outside, around the plug-in's code, so a
    // thread the plug-in starts afterwards must not inherit the priority.
    if !offline && insert.bundle.extension().is_some_and(|kind| kind == "lv2") {
        // SAFETY: only reads the scheduling policy of a live process.
        let policy = unsafe { libc::sched_getscheduler(audio) };
        assert_ne!(policy & libc::SCHED_RESET_ON_FORK, 0, "worker of {what}");
    }
    drop(effect);
    runtime.bridge.join().unwrap();
}

#[test]
#[ignore = "requires RUSTY_TEST_VST3_BUNDLE built by the VST3 fixture harness"]
fn vst3_workers_have_real_time_priority_for_playback_only() {
    if !may_use_real_time() {
        return;
    }
    super::plugin_param_tests::with_required_fixture(|_| {
        let bundle = std::env::var_os("RUSTY_TEST_VST3_BUNDLE").expect("VST3 fixture bundle");
        let mut insert = super::plugin_param_tests::fixture_insert(bundle.into());
        insert.class_id.clear();
        assert_priorities(&insert, false, false);
        assert_priorities(&insert, false, true);
        assert_priorities(&insert, true, false);
    });
}

/// The VST3 fixture's second class is half as loud as its first, so loading
/// the wrong one is heard.
#[test]
#[ignore = "requires RUSTY_TEST_VST3_BUNDLE built by the VST3 fixture harness"]
fn a_saved_vst3_insert_plays_its_own_class_live_and_in_export() {
    super::plugin_param_tests::with_required_fixture(|_| {
        let bundle = std::env::var_os("RUSTY_TEST_VST3_BUNDLE").expect("VST3 fixture bundle");
        let mut chosen = super::plugin_param_tests::fixture_insert(bundle.into());
        chosen.uid = 7;
        chosen.class_id = "5C1D2E304B6F4A119D0E7A521F3B8C44".into();
        let mut track = Track::new(1, "audio", TrackKind::Audio);
        track.live_inserts.push(chosen);
        let mut project = Project::new("vst3 class", Tempo::default());
        project.tracks = vec![track];
        let saved = daw_core::project_to_json(&project, false).unwrap();
        let loaded = daw_core::load_project_bytes(&saved).unwrap().project;
        let insert = &loaded.tracks[0].live_inserts[0];

        let quiet = |out: StereoFrame| out.left == DRY * 0.25 && out.right == DRY * 0.25;
        // Shared playback, pipe playback, and the offline export worker.
        for (offline, force_pipe) in [(false, false), (false, true), (true, true)] {
            let (mut effect, _control, _runtime) =
                prepare_live_plugin_with_transport(insert, RATE, false, offline, force_pipe, false)
                    .unwrap();
            effect.enable_offline_wait();
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut in_a_row = 0;
            while in_a_row < 8 {
                let heard = play_block(&mut effect, quiet);
                in_a_row = if heard.wet == 1 { in_a_row + 1 } else { 0 };
                assert!(
                    Instant::now() < deadline,
                    "offline={offline} pipe={force_pipe}: {heard:?}"
                );
                std::thread::sleep(Duration::from_millis(3));
            }
        }
    });
}

/// Playback waits for the bridge and the worker alike. Without real-time
/// priority on both, other programs make LV2 effects drop to the dry input.
#[test]
fn live_plugin_threads_have_real_time_priority_and_exports_do_not() {
    if !may_use_real_time() {
        return;
    }
    super::plugin_param_tests::with_required_fixture(|clap| {
        let insert = super::plugin_param_tests::fixture_insert(clap);
        assert_priorities(&insert, false, false);
        assert_priorities(&insert, false, true);
        assert_priorities(&insert, true, false);
    });
    if let Some((_, bundle)) = super::live_clap_tests::lv2_fixture() {
        let mut insert = super::plugin_param_tests::fixture_insert(bundle);
        insert.class_id = "urn:rusty:test:lv2:stereo-gain".into();
        assert_priorities(&insert, false, false);
        assert_priorities(&insert, true, false);
    }
}

/// Render at the device's pace on a real-time thread, as the app does, while
/// `act` runs here. `act` seeks by raising the counter it is given.
fn at_the_devices_pace(
    effect: &mut LivePluginEffect,
    act: impl FnOnce(&AtomicU64),
) -> (Heard, Duration) {
    /// Blocks after a seek that the bridge fills with silence, and some more
    /// for the plug-in's own latency.
    const SETTLE: u32 = 24;
    /// Ends the render thread even when `act` panics; the scope joins it.
    struct StopOnDrop<'a>(&'a AtomicBool);
    impl Drop for StopOnDrop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    let (stop, seeks) = (AtomicBool::new(false), AtomicU64::new(0));
    std::thread::scope(|scope| {
        let stop_render = StopOnDrop(&stop);
        let render = scope.spawn(|| {
            let tid = realtime::current_kernel_tid();
            realtime::request_realtime_for_tid(tid, 20);
            let (mut heard, mut worst) = (Heard::default(), Duration::ZERO);
            let (mut seeked, mut settle) = (0, SETTLE);
            let start = Instant::now();
            for block in 0.. {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let due = start + Duration::from_secs(1) * block * LIVE_BLOCK as u32 / RATE;
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
                let seek = seeks.load(Ordering::Acquire);
                if seek != seeked {
                    seeked = seek;
                    settle = SETTLE;
                    effect.reset();
                }
                let began = Instant::now();
                let last = play_block(effect, |out| {
                    out.left != 0.0 && out.right != 0.0 && out.left.is_finite()
                });
                worst = worst.max(began.elapsed());
                heard.missed += last.missed;
                if settle > 0 {
                    settle -= 1;
                } else {
                    heard += Heard { missed: 0, ..last };
                }
            }
            (heard, worst)
        });
        act(&seeks);
        drop(stop_render);
        render.join().unwrap()
    })
}

/// An installed plug-in through its whole life at the device's pace.
/// `RUSTY_SOAK_BUNDLE` and `RUSTY_SOAK_CLASS` name it. `RUSTY_SOAK_PARAM`
/// ("Output gain:0.7") moves one so that its audio differs from the input.
/// Optional: `RUSTY_SOAK_PIPE=1`, `RUSTY_SOAK_SECONDS`, `RUSTY_SOAK_EDITOR=1`.
#[test]
#[ignore = "real-time measurement of an installed plug-in"]
fn measure_a_lifecycle_at_the_devices_pace() {
    let var = |name: &str| std::env::var(format!("RUSTY_SOAK_{name}")).ok();
    let bundle = PathBuf::from(var("BUNDLE").expect("RUSTY_SOAK_BUNDLE"));
    let force_pipe = var("PIPE").is_some_and(|value| value == "1");
    let seconds: u64 = var("SECONDS").map_or(10, |value| value.parse().unwrap());
    let param: Option<(String, f64)> = var("PARAM").map(|value| {
        let (name, value) = value.rsplit_once(':').expect("name:value");
        (name.to_owned(), value.parse().unwrap())
    });
    let screen = var("EDITOR")
        .is_some_and(|value| value == "1")
        .then(|| Screen::private().expect("a private X server"));
    let mut insert = super::plugin_param_tests::fixture_insert(bundle);
    insert.class_id = var("CLASS").unwrap_or_default();
    // Finds the worker for a run that names only an installed plug-in.
    super::plugin_param_tests::with_fixture(|_| {});

    let start = |insert: &ClapLiveInsert| {
        let (mut effect, control, runtime) =
            prepare_live_plugin_with_transport(insert, RATE, false, false, force_pipe, false)
                .unwrap();
        if let Some((name, value)) = &param {
            let id = control.with_params(|table| {
                let names: Vec<_> = table.params.iter().map(|param| &param.info.name).collect();
                let at = names.iter().position(|known| *known == name);
                table.params[at.unwrap_or_else(|| panic!("{name:?} is not in {names:?}"))]
                    .info
                    .id
            });
            assert!(control.set_param(id.unwrap(), *value));
        }
        at_the_devices_pace(&mut effect, |_| {
            std::thread::sleep(Duration::from_secs(1));
        });
        (effect, control, runtime)
    };
    let tell = |what: &str, (heard, worst): (Heard, Duration)| {
        println!(
            "{what}: {} wet, {} dry, {} other, {} missed; longest callback {worst:?}",
            heard.wet, heard.dry, heard.other, heard.missed
        );
        heard
    };
    let wait = |what: &str, mut done: Box<dyn FnMut() -> bool + '_>| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "no {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };

    let (mut effect, control, runtime) = start(&insert);
    let pid = runtime.pid.load(Ordering::Relaxed);
    let steady = tell(
        "play with a seek every 500 ms",
        at_the_devices_pace(&mut effect, |seeks| {
            for _ in 0..seconds * 2 {
                std::thread::sleep(Duration::from_millis(500));
                seeks.fetch_add(1, Ordering::Release);
            }
        }),
    );
    assert!(steady.wet > 0, "the plug-in's audio never differed");
    let mut saved = Vec::new();
    tell(
        "10 saves",
        at_the_devices_pace(&mut effect, |_| {
            for _ in 0..10 {
                std::thread::sleep(Duration::from_millis(100));
                saved = control.capture_state(STATE_TIMEOUT).unwrap();
            }
        }),
    );
    println!("state: {} bytes", saved.len());

    let title = "Lifecycle measurement";
    if let Some(screen) = &screen {
        let mut slowest = Duration::ZERO;
        tell(
            "20 editor cycles",
            at_the_devices_pace(&mut effect, |_| {
                for cycle in 0..20 {
                    let asked = Instant::now();
                    control.open_editor(title);
                    wait(
                        "open editor",
                        Box::new(|| control.editor_state() == EditorState::Open),
                    );
                    slowest = slowest.max(asked.elapsed());
                    let window = screen.editor(title).expect("a visible editor");
                    std::thread::sleep(Duration::from_millis(100));
                    if cycle % 2 == 0 {
                        control.close_editor();
                    } else {
                        screen.click_close(window);
                    }
                    wait(
                        "closed editor",
                        Box::new(|| {
                            control.editor_state() == EditorState::Closed
                                && screen.editor(title).is_none()
                        }),
                    );
                }
            }),
        );
        println!("slowest editor opening: {slowest:?}");
        control.open_editor(title);
    }
    assert_eq!(runtime.pid.load(Ordering::Relaxed), pid);

    tell(
        "worker killed after 200 ms",
        at_the_devices_pace(&mut effect, |_| {
            std::thread::sleep(Duration::from_millis(200));
            // SAFETY: this signals only the worker process that this test started.
            assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
            wait(
                "end of the bridge",
                Box::new(|| runtime.bridge.is_finished()),
            );
            std::thread::sleep(Duration::from_millis(200));
        }),
    );
    assert_eq!(control.editor_state(), EditorState::Closed);
    drop(effect);
    runtime.bridge.join().unwrap();

    if !saved.is_empty() {
        let format = match insert.bundle.extension().and_then(|kind| kind.to_str()) {
            Some("vst3") => FORMAT_VST3,
            Some("lv2") => daw_core::plugin_state::FORMAT_LV2,
            _ => FORMAT_CLAP,
        };
        insert.class_id.clone_from(&runtime.class_id);
        let class = insert.class_id.clone();
        insert.state = Some(
            daw_core::plugin_state::PluginStateBlob::from_bytes(format, class, RATE, &saved)
                .unwrap(),
        );
    }
    let (mut effect, control, runtime) = start(&insert);
    let again = tell(
        "started again",
        at_the_devices_pace(&mut effect, |_| {
            if screen.is_some() {
                control.open_editor(title);
                wait(
                    "open editor",
                    Box::new(|| control.editor_state() == EditorState::Open),
                );
            }
            std::thread::sleep(Duration::from_secs(1));
        }),
    );
    assert!(again.wet > 0, "no audio after the crash");
    drop(effect);
    runtime.bridge.join().unwrap();
}
