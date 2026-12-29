// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use std::path::Path;
use std::process::Command;

fn run_real_offline_plugin(insert: ClapLiveInsert, instrument: bool) {
    let (effect, control, runtime) = prepare_offline_plugin(&insert, 48_000, instrument).unwrap();
    let missed = effect.missed_counter();
    let mut builder = GraphBuilder::new(48_000);
    let mut spec = if instrument {
        let mut spec = NodeSpec::midi(9);
        spec.source = Source::Silence;
        spec
    } else {
        NodeSpec::audio(
            9,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        )
    };
    spec.effects.add_live(effect);
    spec.latency_samples = daw_engine::live_plugin::LIVE_DELAY + control.latency_samples() as usize;
    builder
        .add_node(spec)
        .add_node(NodeSpec::master(MASTER_ID))
        .route(9, MASTER_ID, 1.0);
    let mut graph = builder.build().unwrap();
    if instrument {
        graph.live_midi(9, 0, LiveMidiMessage::NoteOn(60, 100));
    }
    let mut peak = 0.0_f32;
    for frame in 0..(daw_engine::live_plugin::LIVE_DELAY as u64 + 8_192) {
        let out = graph.render_frame(frame);
        peak = peak.max(out.left.abs()).max(out.right.abs());
    }
    if instrument {
        graph.live_midi(9, 0, LiveMidiMessage::Panic);
    }
    drop(graph);
    runtime.bridge.join().unwrap();
    assert_eq!(missed.load(Ordering::Relaxed), 0);
    assert!(peak > 0.001, "real offline plug-in returned peak {peak}");
}

#[test]
#[ignore = "requires RUSTY_TEST_VST3_BUNDLE built by the VST3 fixture harness"]
fn shared_normal_entry_survives_stopped_and_killed_worker_without_waiting_in_callback() {
    super::plugin_param_tests::with_fixture(|clap| {
        for bundle in [
            clap,
            PathBuf::from(std::env::var_os("RUSTY_TEST_VST3_BUNDLE").expect("VST3 fixture bundle")),
        ] {
            let mut insert = super::plugin_param_tests::fixture_insert(bundle.clone());
            if bundle.extension().is_some_and(|s| s == "vst3") {
                insert.class_id.clear();
            }
            let (mut effect, _, runtime) =
                prepare_live_plugin(&insert, 48_000, false, false).unwrap();
            let pid = runtime.pid.load(Ordering::Relaxed);
            assert_ne!(pid, 0);
            assert!(
                fs::read_to_string(format!("/proc/{pid}/maps"))
                    .unwrap()
                    .contains("memfd:rusty-live-shm")
            );
            let mut worst = Duration::ZERO;
            let render = |effect: &mut LivePluginEffect, worst: &mut Duration| {
                let start = std::time::Instant::now();
                let mut last = StereoFrame::ZERO;
                for _ in 0..128 {
                    last = effect.process(StereoFrame {
                        left: 0.25,
                        right: 0.25,
                    });
                }
                *worst = (*worst).max(start.elapsed());
                last
            };
            for _ in 0..20 {
                render(&mut effect, &mut worst);
                std::thread::sleep(Duration::from_micros(2667));
            }
            // SAFETY: this test signals only the child PID it just created.
            assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGSTOP) }, 0);
            for _ in 0..20 {
                render(&mut effect, &mut worst);
                std::thread::sleep(Duration::from_micros(2667));
            }
            // SAFETY: resume the same owned child before testing process death.
            assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGCONT) }, 0);
            for _ in 0..20 {
                render(&mut effect, &mut worst);
                std::thread::sleep(Duration::from_micros(2667));
            }
            // SAFETY: terminate only the isolated child of this test.
            assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
            for block in 0..20 {
                let last = render(&mut effect, &mut worst);
                if block > 8 {
                    assert_eq!(
                        last.left, 0.25,
                        "dead effect uses latency-matched dry input"
                    );
                }
                std::thread::sleep(Duration::from_micros(2667));
            }
            assert!(runtime.missed_blocks.load(Ordering::Relaxed) > 0);
            assert!(
                worst < Duration::from_millis(10),
                "callback waited for worker: {worst:?}"
            );
            drop(effect);
            let join_start = std::time::Instant::now();
            runtime.bridge.join().unwrap();
            assert!(join_start.elapsed() < Duration::from_secs(2));
            eprintln!(
                "normal shared entry {bundle:?}: PID {pid}, worst 128-frame callback {worst:?}, worker reaped"
            );
            assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
        }
    });
}

#[test]
#[ignore = "paced capacity measurement with external fixture"]
fn measure_paced_bridge_capacity() {
    let path = PathBuf::from(std::env::var_os("RUSTY_SOAK_BUNDLE").expect("bundle"));
    let class = std::env::var("RUSTY_SOAK_CLASS").unwrap_or_default();
    let instances: u32 = std::env::var("RUSTY_SOAK_INSTANCES")
        .unwrap()
        .parse()
        .unwrap();
    let seconds: u64 = std::env::var("RUSTY_SOAK_SECONDS")
        .unwrap()
        .parse()
        .unwrap();
    let delay: usize = std::env::var("RUSTY_SOAK_DELAY").unwrap().parse().unwrap();
    let force_pipe = std::env::var("RUSTY_SOAK_PIPE").is_ok_and(|value| value == "1");
    let mut builder = GraphBuilder::new(48000);
    builder.add_node(NodeSpec::master(MASTER_ID));
    let mut runtimes = Vec::new();
    let mut counters = Vec::new();
    for id in 1..=instances {
        let config = ClapLiveInsert {
            uid: u64::from(id),
            bundle: path.clone(),
            class_id: class.clone(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        };
        let (mut effect, _, runtime) =
            prepare_live_plugin_with_transport(&config, 48000, false, false, force_pipe, false)
                .unwrap();
        effect.set_bridge_delay_blocks(delay);
        let mut spec = NodeSpec::audio(
            id,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        );
        spec.latency_samples = effect.declared_latency_samples();
        counters.push(effect.missed_counter());
        spec.effects.add_live(effect);
        builder
            .add_node(spec)
            .route(id, MASTER_ID, 1.0 / instances as f32);
        runtimes.push(runtime);
    }
    let mut graph = builder.build().unwrap();
    let mut output = [StereoFrame::ZERO; LIVE_BLOCK];
    let start = std::time::Instant::now();
    let cpu = || {
        // SAFETY: zero initializes the output struct passed to getrusage.
        let mut r: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: r points to valid writable storage.
        assert_eq!(unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut r) }, 0);
        let sec = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
        sec(r.ru_utime) + sec(r.ru_stime)
    };
    let cpu_start = cpu();
    let mut worst = Duration::ZERO;
    let mut overruns = 0;
    let mut first_miss = None;
    let mut peak = 0.0_f32;
    let mut rendered = 0;
    let stop_on_miss = std::env::var("RUSTY_SOAK_STOP_ON_MISS").is_ok_and(|value| value == "1");
    for block in 0..seconds * 375 {
        rendered = block + 1;
        let deadline = start + Duration::from_nanos(block * 8_000_000 / 3);
        if let Some(wait) = deadline.checked_duration_since(std::time::Instant::now()) {
            std::thread::sleep(wait);
        }
        let now = std::time::Instant::now();
        graph.render_block(block * LIVE_BLOCK as u64, &mut output);
        worst = worst.max(now.elapsed());
        for frame in &output {
            peak = peak.max(frame.left.abs()).max(frame.right.abs());
        }
        overruns += u64::from(start.elapsed() > Duration::from_nanos((block + 1) * 8_000_000 / 3));
        if first_miss.is_none() && counters.iter().any(|c| c.load(Ordering::Relaxed) != 0) {
            first_miss = Some(block);
            if stop_on_miss {
                break;
            }
        }
    }
    if first_miss.is_none() {
        assert!(peak > 0.001, "soak produced no audio");
    }
    let misses: Vec<_> = counters.iter().map(|c| c.load(Ordering::Relaxed)).collect();
    eprintln!(
        "soak {path:?} pipe={force_pipe} instances={instances} delay_blocks={delay} wall={:?} first_miss={first_miss:?} misses={misses:?} worst_callback={worst:?} schedule_overruns={overruns} host_cpu_seconds={:.6} rendered_blocks={rendered} peak={peak:.5}",
        start.elapsed(),
        cpu() - cpu_start
    );
    drop(graph);
    for runtime in runtimes {
        runtime.bridge.join().unwrap();
    }
}

#[test]
fn rejects_missing_clap_without_starting_child() {
    let config = ClapLiveInsert {
        uid: 0,
        bundle: PathBuf::from("/no/such/rustie-live-plugin.clap"),
        class_id: "example".into(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: None,
    };
    assert!(prepare_live_clap(&config, 44_100).is_err());
}

#[test]
fn worker_handshake_rejects_legacy_and_mismatched_versions_before_writing() {
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    let timeout = Duration::from_secs(1);

    // Legacy unversioned readiness: b"R" + latency + tail (9 bytes).
    let (mut parent, mut worker) = UnixStream::pair().unwrap();
    let mut legacy = [0_u8; 9];
    legacy[0] = b'R';
    legacy[1..].copy_from_slice(
        &PluginTiming {
            latency: 10,
            tail: 20,
        }
        .encode(),
    );
    worker.write_all(&legacy).unwrap();
    let error = read_live_worker_ready(&mut parent, timeout).unwrap_err();
    assert!(error.contains("protocol marker mismatch"), "{error}");
    assert!(error.contains("legacy or incompatible worker"), "{error}");
    worker.set_nonblocking(true).unwrap();
    let mut probe = [0_u8; 1];
    assert!(
        matches!(std::io::Read::read(&mut worker, &mut probe), Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock),
        "app wrote to a rejected legacy worker"
    );

    // Same magic with an incompatible protocol version.
    let (mut parent, mut worker) = UnixStream::pair().unwrap();
    let mut wrong = daw_engine::live_plugin::encode_worker_ready(PluginTiming::default());
    wrong[4..8].copy_from_slice(&3_u32.to_le_bytes());
    worker.write_all(&wrong[..8]).unwrap();
    let error = read_live_worker_ready(&mut parent, timeout).unwrap_err();
    assert!(error.contains("version 3"), "{error}");
    assert!(error.contains("required version 6"), "{error}");
    worker.set_nonblocking(true).unwrap();
    assert!(
        matches!(std::io::Read::read(&mut worker, &mut probe), Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock),
        "app wrote to a version-mismatched worker"
    );

    // Matching version: the staged reader decodes the timing.
    let (mut parent, mut worker) = UnixStream::pair().unwrap();
    let timing = PluginTiming {
        latency: 17,
        tail: 4096,
    };
    worker
        .write_all(&daw_engine::live_plugin::encode_worker_ready(timing))
        .unwrap();
    assert_eq!(read_live_worker_ready(&mut parent, timeout), Ok(timing));
}

/// Compile the in-tree LV2 fixture bundle with the system compiler. `None`
/// when the tools or the worker binary are absent, unless
/// `RUSTY_REQUIRE_LV2_TEST` says they must be there, as CI does.
pub(in crate::studio) fn lv2_fixture() -> Option<(PathBuf, PathBuf)> {
    static FIXTURE: std::sync::OnceLock<Option<(PathBuf, PathBuf)>> = std::sync::OnceLock::new();
    let built = FIXTURE.get_or_init(build_lv2_fixture).clone();
    assert!(
        built.is_some() || std::env::var_os("RUSTY_REQUIRE_LV2_TEST").is_none(),
        "the required LV2 fixture could not be built"
    );
    built
}

fn build_lv2_fixture() -> Option<(PathBuf, PathBuf)> {
    let exe = std::env::current_exe().ok()?;
    let worker = exe
        .ancestors()
        .skip(1)
        .take(6)
        .map(|dir| dir.join("daw-plugin-host"))
        .find(|candidate| candidate.is_file());
    let Some(worker) = worker else {
        eprintln!("skipped: run `cargo test --workspace` to build the plug-in worker");
        return None;
    };
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../daw-plugin-host/tests/fixtures/05-lv2");
    let flags = Command::new("pkg-config")
        .args(["--cflags-only-I", "lv2"])
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    let flags = String::from_utf8_lossy(&flags.stdout).into_owned();
    let root = std::env::temp_dir().join(format!("rusty-lv2-ui-{}", std::process::id()));
    let bundle = root.join("rusty-test.lv2");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&bundle).unwrap();
    for name in ["fixture.ttl", "manifest.ttl"] {
        fs::copy(source.join("rusty-test.lv2").join(name), bundle.join(name)).unwrap();
    }
    for (src, out) in [
        ("fixture.c", "rusty-test.so"),
        ("stereo.c", "rusty-stereo.so"),
        ("filestate.c", "rusty-filestate.so"),
    ] {
        let status = Command::new(std::env::var_os("CC").unwrap_or_else(|| "cc".into()))
            .args(["-std=c11", "-O2", "-fPIC", "-shared", "-fvisibility=hidden"])
            .args(flags.split_whitespace())
            .arg(source.join(src))
            .arg("-o")
            .arg(bundle.join(out))
            .status()
            .ok()?;
        assert!(status.success(), "fixture {src} failed to compile");
    }
    // SAFETY: every test that sets these variables sets identical values.
    unsafe {
        std::env::set_var("RUSTY_PLUGIN_WORKER", &worker);
        std::env::set_var("LV2_PATH", &root);
    }
    Some((worker, bundle))
}

fn tone_graph_through(effect: LivePluginEffect) -> daw_engine::AudioGraph {
    let mut builder = GraphBuilder::new(48_000);
    let mut spec = NodeSpec::audio(
        9,
        Source::Tone {
            frequency_hz: 440.0,
            phase: 0.0,
        },
    );
    spec.effects.add_live(effect);
    builder
        .add_node(spec)
        .add_node(NodeSpec::master(MASTER_ID))
        .route(9, MASTER_ID, 1.0);
    builder.build().unwrap()
}

fn render_tone_through(effect: LivePluginEffect, frames: usize) -> Vec<f32> {
    let mut graph = tone_graph_through(effect);
    (0..frames)
        .map(|frame| graph.render_frame(frame as u64).left)
        .collect()
}

fn filestate_insert(bundle: &Path) -> ClapLiveInsert {
    ClapLiveInsert {
        uid: 0,
        bundle: bundle.to_path_buf(),
        class_id: "urn:rusty:test:lv2:filestate".into(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: None,
    }
}

#[test]
fn parameter_replay_waits_for_the_last_processed_block_before_save() {
    let (mut effect, mut worker) = live_plugin_pair();
    let control = effect.control();
    let bridge_control = control.clone();
    let delay = daw_engine::live_plugin::LIVE_DELAY / LIVE_BLOCK;
    effect.enable_offline_wait();
    effect.set_bridge_delay_blocks(delay);
    let values = (0..=daw_engine::plugin_params::LIVE_PARAM_CAPACITY as u32)
        .map(|id| (id, 0.25))
        .collect::<Vec<_>>();
    let last = values.last().unwrap().0;
    let bridge = std::thread::spawn(move || {
        let mut last_value = None;
        while !worker.stopped() {
            if let Some(block) = worker.recv() {
                if let Some(param) = block.param_events().iter().find(|param| param.id == last) {
                    // Force the final audio reply to lag behind submission.
                    std::thread::sleep(Duration::from_millis(25));
                    if let Some(request) = bridge_control.take_state_request() {
                        bridge_control.deliver_state(
                            request,
                            Err("state overtook the final parameter block".into()),
                        );
                    }
                    last_value = Some(param.value);
                }
                assert!(worker.send(block));
            }
            if let Some(request) = bridge_control.take_state_request() {
                let state = last_value
                    .map(|value| value.to_le_bytes().to_vec())
                    .ok_or_else(|| "state overtook parameter replay".to_owned());
                bridge_control.deliver_state(request, state);
            }
            std::thread::yield_now();
        }
    });
    let result = capture_after_parameter_replay(
        &mut effect,
        &control,
        delay,
        &values,
        Duration::from_secs(1),
    );
    drop(effect);
    bridge.join().unwrap();
    assert_eq!(result.unwrap(), 0.25_f64.to_le_bytes());
}

/// Acceptance (brief 300): state saved through the production control path
/// survives a cold reopen, and normal playback and offline export render
/// the same samples through the real isolated worker.
#[test]
fn lv2_file_state_reopens_cold_and_export_matches_playback() {
    let Some((_worker, bundle)) = lv2_fixture() else {
        return;
    };
    // Session one: move the gain knob to 2.0 and save through the control path.
    let mut first = filestate_insert(&bundle);
    first.uid = 42;
    let (effect, control, runtime) = prepare_offline_plugin(&first, 48_000, false).unwrap();
    assert!(control.set_param(2, 0.5));
    use daw_engine::session::{
        SessionClock, SessionEnvelope, SessionLane, SessionLaunch, SessionVoice, TrackLaunch,
    };
    let mut frames = vec![
        StereoFrame {
            left: 0.2,
            right: 0.2
        };
        8_192
    ];
    // The fixture changes an opaque file-backed polarity flag only
    // after the envelope has begun, independently of any control port.
    frames[4_200] = StereoFrame {
        left: 0.95,
        right: 0.95,
    };
    let mut node = NodeSpec::audio(
        9,
        Source::Samples {
            frames: frames.into(),
            start_frame: 0,
        },
    );
    node.effects.add_live(effect);
    let clip = Clip {
        id: 8,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Midi(MidiClip::default()),
        scale_override: None,
        envelopes: Vec::new(),
        groove: None,
        color: None,
        session_capture: None,
        take_id: None,
    };
    let mut lane = AutomationLane::new(AutomationTarget::PluginParam {
        insert_uid: 42,
        param_id: 2,
    });
    lane.set_point(MusicalTime::ZERO, 0.0);
    let voice = SessionVoice::new(&clip).with_envelopes(vec![SessionEnvelope::new(
        9,
        AutomationParam::Plugin {
            insert: 42,
            param: 2,
        },
        daw_core::ClipEnvelope {
            lane,
            loop_ticks: None,
        },
    )]);
    let clock = Arc::new(SessionClock::new(&daw_core::TempoMap::default(), 48_000).unwrap());
    node.session = Some(SessionLane::new(clock, 0, vec![voice], None));
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(node)
        .add_node(NodeSpec::master(MASTER_ID))
        .route(9, MASTER_ID, 1.0);
    // The Session clip drives the authoritative worker's gain to zero.
    // Project state must still capture manually selected gain 2.0.
    let (mut driver, mut engine) = daw_engine::create_engine(builder.build().unwrap());
    driver.immediate(EngineCommand::Play).unwrap();
    let mut scratch = vec![0.0; 8_192];
    engine.process_interleaved(&mut scratch, 2);
    let mut launch = SessionLaunch::new(0);
    launch.tracks[0] = TrackLaunch::Clip(8);
    driver.launch_session(launch).unwrap();
    engine.process_interleaved(&mut scratch, 2);
    assert!(control.has_session_automation());
    assert!(scratch[4_096..].iter().all(|sample| sample.abs() < 0.0001));
    let bytes = capture_project_insert_state(
        &first,
        48_000,
        &control,
        daw_core::plugin_state::FORMAT_LV2,
        &runtime.class_id,
        false,
        control.capture_state(STATE_TIMEOUT).unwrap(),
    )
    .unwrap();
    drop(engine);
    drop(driver);
    assert!(bytes.starts_with(b"RLV3"), "state is URI keyed");
    let blob = daw_core::plugin_state::PluginStateBlob::from_bytes(
        daw_core::plugin_state::FORMAT_LV2,
        runtime.class_id.clone(),
        48_000,
        &bytes,
    )
    .unwrap();
    runtime.bridge.join().unwrap();

    // Session two: a new worker process restores it; the knob default is 1.0.
    let mut reopened = filestate_insert(&bundle);
    reopened.state = Some(blob);
    let (mut live, live_control, live_runtime) =
        prepare_live_plugin(&reopened, 48_000, false, false).unwrap();
    // The normal entry keeps its deadline path; give the synthetic render
    // the bounded wait the other bridge tests use.
    live.enable_offline_wait();
    let (export, _, export_runtime) = prepare_offline_plugin(&reopened, 48_000, false).unwrap();
    let delay = live_runtime.bridge_delay_blocks * LIVE_BLOCK;
    let frames = delay + 8 * LIVE_BLOCK;
    let playback = render_tone_through(live, frames);
    let exported = render_tone_through(export, frames);
    drop(live_control);
    let export_delay = export_runtime.bridge_delay_blocks * LIVE_BLOCK;
    live_runtime.bridge.join().unwrap();
    export_runtime.bridge.join().unwrap();

    // Reference tone without any plug-in.
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(
            9,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        ))
        .add_node(NodeSpec::master(MASTER_ID))
        .route(9, MASTER_ID, 1.0);
    let mut graph = builder.build().unwrap();
    let tone: Vec<f32> = (0..frames)
        .map(|f| graph.render_frame(f as u64).left)
        .collect();
    assert_eq!(playback.len(), exported.len());
    for n in 0..frames - delay.max(export_delay) {
        assert!(
            (playback[n + delay] + 2.0 * tone[n]).abs() < 1e-5,
            "saved manual gain and live polarity did not both apply at {n}: {} vs {}",
            playback[n + delay],
            -2.0 * tone[n]
        );
        assert!(
            (exported[n + export_delay] + 2.0 * tone[n]).abs() < 1e-5,
            "export differs from the restored gain at {n}"
        );
    }
    let peak = |samples: &[f32]| samples.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
    let checked = frames - delay.max(export_delay);
    assert!(peak(&tone[..checked]) > 0.01, "reference tone is silent");
    assert!(
        (peak(&playback) - 2.0 * peak(&tone[..checked])).abs() < 1e-4,
        "restored gain missing from playback peak"
    );
    assert!((peak(&exported) - peak(&playback)).abs() < 1e-6);
}

/// Opt-in, installed plug-ins: the export path and normal playback must
/// give the same samples for a real LV2 effect, with no fallback block.
fn assert_real_lv2_export_matches_playback(bundle: &str, uri: &str) {
    let bundle = PathBuf::from(bundle);
    let insert = ClapLiveInsert {
        uid: 0,
        bundle: bundle.clone(),
        class_id: uri.into(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: None,
    };
    let (mut live, _live_control, live_runtime) =
        prepare_live_plugin(&insert, 48_000, false, false).unwrap();
    live.enable_offline_wait();
    let live_missed = live.missed_counter();
    let (export, _export_control, export_runtime) =
        prepare_offline_plugin(&insert, 48_000, false).unwrap();
    let export_missed = export.missed_counter();
    let delay = live_runtime.bridge_delay_blocks * LIVE_BLOCK;
    let export_delay = export_runtime.bridge_delay_blocks * LIVE_BLOCK;
    let frames = delay.max(export_delay) + 48_000;
    let playback = render_tone_through(live, frames);
    let exported = render_tone_through(export, frames);
    live_runtime.bridge.join().unwrap();
    export_runtime.bridge.join().unwrap();
    assert_eq!(live_missed.load(Ordering::Relaxed), 0, "playback fell back");
    assert_eq!(export_missed.load(Ordering::Relaxed), 0, "export fell back");
    let peak = playback.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
    assert!(peak > 0.001, "{uri} produced peak {peak}");
    let worst = (0..frames - delay.max(export_delay))
        .map(|n| (playback[n + delay] - exported[n + export_delay]).abs())
        .fold(0.0_f32, f32::max);
    eprintln!("{uri}: peak {peak:.5}, worst playback-vs-export difference {worst:e}");
    assert!(worst < 1e-5, "export differs from playback by {worst}");
}

#[test]
#[ignore = "requires installed lsp-plugins LV2 and the built daw-plugin-host (RUSTY_PLUGIN_WORKER)"]
fn real_lsp_lv2_compressor_export_matches_playback() {
    assert_real_lv2_export_matches_playback(
        "/usr/lib/lv2/lsp-plugins.lv2",
        "http://lsp-plug.in/plugins/lv2/compressor_stereo",
    );
}

#[test]
#[ignore = "requires installed x42-plugins LV2 and the built daw-plugin-host (RUSTY_PLUGIN_WORKER)"]
fn real_x42_dpl_lv2_limiter_export_matches_playback() {
    assert_real_lv2_export_matches_playback(
        "/usr/lib/lv2/dpl.lv2",
        "http://gareus.org/oss/lv2/dpl#stereo",
    );
}

#[test]
fn native_state_rejects_another_plugins_identity_before_worker_spawn() {
    use daw_core::plugin_state::{FORMAT_CLAP, FORMAT_VST3, PluginStateBlob};
    let mut insert = ClapLiveInsert {
        uid: 0,
        bundle: PathBuf::from("/not/a/real/plugin.clap"),
        class_id: "our.class".to_owned(),
        enabled: true,
        state: Some(
            PluginStateBlob::from_bytes(FORMAT_CLAP, "foreign.class", 44_100, b"state").unwrap(),
        ),
        last_touched: None,
        sidechain: None,
    };
    let mismatch = decode_state_for_insert(&insert, FORMAT_CLAP).unwrap_err();
    assert_eq!(mismatch, "saved state belongs to a different plug-in");
    assert!(!mismatch.contains("foreign.class"));
    assert!(decode_state_for_insert(&insert, FORMAT_VST3).is_err());

    insert.state.as_mut().unwrap().plugin_uid = "our.class".to_owned();
    assert_eq!(
        decode_state_for_insert(&insert, FORMAT_CLAP).unwrap(),
        Some(b"state".to_vec())
    );

    // Old blobs without a UID remain accepted when the bytes are valid.
    insert.state.as_mut().unwrap().plugin_uid.clear();
    assert_eq!(
        decode_state_for_insert(&insert, FORMAT_CLAP).unwrap(),
        Some(b"state".to_vec())
    );
    insert.state.as_mut().unwrap().data_hex = "definitely-not-hex".into();
    assert!(decode_state_for_insert(&insert, FORMAT_CLAP).is_err());

    insert.state = None;
    assert!(
        decode_state_for_insert(&insert, FORMAT_CLAP)
            .unwrap()
            .is_none()
    );
}

#[test]
#[ignore = "requires /usr/lib/clap/lsp-plugins.clap and the built daw-plugin-host"]
fn real_lsp_clap_limiter_processes_non_realtime_without_fallback() {
    run_real_offline_plugin(
        ClapLiveInsert {
            uid: 0,
            bundle: PathBuf::from("/usr/lib/clap/lsp-plugins.clap"),
            class_id: "in.lsp-plug.limiter_stereo".into(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        },
        false,
    );
}

#[test]
#[ignore = "requires an official Surge XT CLAP fixture in RUSTIE_SURGE_CLAP"]
fn real_surge_xt_clap_instrument_processes_non_realtime_without_fallback() {
    let bundle = std::env::var_os("RUSTIE_SURGE_CLAP")
        .map(PathBuf::from)
        .expect("RUSTIE_SURGE_CLAP must name the official Surge XT.clap bundle");
    let class_id = std::env::var("RUSTIE_SURGE_CLAP_CLASS")
        .unwrap_or_else(|_| "org.surge-synth-team.surge-xt".into());
    run_real_offline_plugin(
        ClapLiveInsert {
            uid: 0,
            bundle,
            class_id,
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        },
        true,
    );
}

#[test]
#[ignore = "requires an official Surge XT VST3 fixture in RUSTIE_SURGE_VST3"]
fn real_surge_xt_vst3_instrument_processes_non_realtime_without_fallback() {
    let bundle = std::env::var_os("RUSTIE_SURGE_VST3")
        .map(PathBuf::from)
        .expect("RUSTIE_SURGE_VST3 must name the official Surge XT.vst3 bundle");
    let class_id = std::env::var("RUSTIE_SURGE_VST3_CLASS")
        .unwrap_or_else(|_| "ABCDEF019182FAEB566D624153675854".into());
    run_real_offline_plugin(
        ClapLiveInsert {
            uid: 0,
            bundle,
            class_id,
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        },
        true,
    );
}
