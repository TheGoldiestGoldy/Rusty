// SPDX-License-Identifier: GPL-3.0-or-later
mod crash_log;
mod file_drag;
mod file_window;
mod midi_clock_out;
mod project_media;
mod studio;

/// What the audio callback reads is built in memory that the app shares with
/// the audio engine process (see `daw_engine::process`).
#[cfg(not(feature = "rt-guard"))]
#[global_allocator]
static ALLOCATOR: daw_engine::process::SharedAllocator =
    daw_engine::process::SharedAllocator(std::alloc::System);
#[cfg(feature = "rt-guard")]
#[global_allocator]
static ALLOCATOR: daw_engine::process::SharedAllocator<assert_no_alloc::AllocDisabler> =
    daw_engine::process::SharedAllocator(assert_no_alloc::AllocDisabler);

/// This string is embedded at compile time, not inferred from a later source checkout.
pub(crate) const RUSTY_DISPLAY_VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"), "-dev");
pub(crate) const RUSTY_BUILD_SHA: &str = env!("RUSTY_BUILD_SHA");

pub(crate) fn rusty_full_version() -> String {
    format!("Rusty {} ({})", RUSTY_DISPLAY_VERSION, RUSTY_BUILD_SHA)
}

/// Installed builds use the Rusty-branded worker; developer workspaces retain
/// the historical Cargo binary name so existing test commands keep working.
pub(crate) fn plugin_worker_path() -> Result<std::path::PathBuf, String> {
    if let Some(path) = std::env::var_os("RUSTY_PLUGIN_WORKER") {
        let path = std::path::PathBuf::from(path);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "RUSTY_PLUGIN_WORKER does not name a file: {}",
            path.display()
        ));
    }
    let exe = std::env::current_exe().map_err(|e| format!("Locate plugin worker: {e}"))?;
    let installed = exe.with_file_name("rusty-plugin-host");
    if installed.is_file() {
        Ok(installed)
    } else {
        Ok(exe.with_file_name("daw-plugin-host"))
    }
}

/// A native Rusty project path uses the user-facing project suffix.
fn is_native_project_path(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "rusty")
}

/// The app's loading step, without writing anything: the same upgrade and
/// refusal rules as `load_project_bytes`, then the same relative media paths.
fn load_checked_project(path: &std::path::Path) -> Result<daw_core::Project, String> {
    if !is_native_project_path(path) {
        return Err("Check a Rusty project with the .rusty extension.".into());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let mut project = daw_core::load_project_bytes(&bytes)?.project;
    let absolute =
        std::path::absolute(path).map_err(|e| format!("Cannot resolve {}: {e}", path.display()))?;
    project_media::resolve_opened_paths(&mut project, &absolute)?;
    Ok(project)
}

/// Headless preflight: validates the model and decodes its referenced audio.
/// Does not connect to any sound device.
fn check_project_file(path: &std::path::Path) -> Result<(), String> {
    use daw_core::ClipKind;
    use std::collections::HashSet;
    let mut project = load_checked_project(path)?;
    project
        .validate_groups()
        .map_err(|e| format!("Invalid project routing: {e}"))?;
    project
        .prepare_session()
        .map_err(|error| match project.captured_clip_problem() {
            Some(problem) => problem,
            None => error.to_string(),
        })?;
    let mut ids = HashSet::new();
    let arrangement_clips: usize = project.tracks.iter().map(|t| t.clips.len()).sum();
    let session_clips: usize = project.tracks.iter().map(|t| t.session_slots.len()).sum();
    let mut audio_files = HashSet::new();
    for track in &project.tracks {
        if !ids.insert(track.id) {
            return Err(format!("Repeated track ID {}", track.id));
        }
        for clip in track.all_clips() {
            if !ids.insert(clip.id) {
                return Err(format!("Repeated clip ID {}", clip.id));
            }
            if clip.duration.ticks() <= 0 {
                return Err(format!("Clip {} has a nonpositive duration", clip.id));
            }
            if let ClipKind::Audio(audio) = &clip.kind {
                audio_files.insert(audio.source.clone());
            }
        }
    }
    if project.tracks.is_empty()
        || arrangement_clips + session_clips == 0
        || project.tracks.len() > daw_core::session::MAX_TRACKS
    {
        return Err("Project has no playable clips or exceeds the prototype's limits".into());
    }
    for path in &audio_files {
        daw_engine::decode_to_source(path, 48_000, 0)
            .map_err(|e| format!("Review audio {}: {e}", path.display()))?;
    }
    println!(
        "Review project valid: {} tracks, {} Arrangement clips, {} Session slots, {} decoded audio files",
        project.tracks.len(),
        arrangement_clips,
        session_clips,
        audio_files.len()
    );
    Ok(())
}

/// Wait for a command to appear in render telemetry from the native sink.
fn wait_for_probe_transport(wait_ms: u64, mut observed: impl FnMut() -> bool) -> Option<()> {
    let timeout = std::time::Duration::from_millis(wait_ms);
    let started = std::time::Instant::now();
    loop {
        if observed() {
            return Some(());
        }
        if started.elapsed() >= timeout {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// winit has no file drag and drop on Wayland, so a Wayland session runs Rusty
/// under XWayland. `RUSTY_WAYLAND=1` keeps native Wayland. So does an X side
/// that cannot be used: winit cannot fall back once X11 has been requested.
/// X11 sessions are left to winit.
fn prefers_xwayland(
    wayland: Option<&std::ffi::OsStr>,
    display: Option<&std::ffi::OsStr>,
    keep_wayland: Option<&std::ffi::OsStr>,
    x11_usable: impl FnOnce() -> bool,
) -> bool {
    let set = |value: Option<&std::ffi::OsStr>| value.is_some_and(|value| !value.is_empty());
    set(wayland) && set(display) && keep_wayland.is_none_or(|value| value != "1") && x11_usable()
}

/// Both things winit needs at startup: the X keyboard library, which it panics
/// without, and an X server that accepts this process.
fn x11_usable() -> bool {
    xkbcommon_dl::x11::xkbcommon_x11_option().is_some() && x11rb::connect(None).is_ok()
}

fn display_backend_hook() -> Option<eframe::EventLoopBuilderHook> {
    let env = |name| std::env::var_os(name);
    let wayland = env("WAYLAND_DISPLAY").or_else(|| env("WAYLAND_SOCKET"));
    prefers_xwayland(
        wayland.as_deref(),
        env("DISPLAY").as_deref(),
        env("RUSTY_WAYLAND").as_deref(),
        x11_usable,
    )
    .then(|| -> eframe::EventLoopBuilderHook {
        Box::new(|builder| {
            use winit::platform::x11::EventLoopBuilderExtX11 as _;
            builder.with_x11();
        })
    })
}

fn main() -> eframe::Result {
    // Startup timings are measured from here, before argument parsing, and
    // logged by StartupTrace when the loading window hands over.
    let process_start = std::time::Instant::now();
    let args = std::env::args().collect::<Vec<_>>();
    if let [_, operation, request] = args.as_slice()
        && operation == daw_engine::driver::JACK_CONTROL_ARG
    {
        if let Err(error) = daw_engine::driver::run_jack_control(request) {
            eprintln!("JACK control request failed: {error}");
            std::process::exit(2);
        }
        return Ok(());
    }
    crash_log::install(rusty_full_version());
    if let Ok(exe) = std::env::current_exe() {
        daw_engine::driver::set_jack_control_executable(exe);
    }
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("{}", rusty_full_version());
        return Ok(());
    }
    // Before anything below starts a thread. Without it, the app plays by
    // itself.
    if let Err(reason) = daw_engine::process::prepare() {
        eprintln!("Rusty renders audio in the app itself: {reason}");
    }
    if let Some(index) = args.iter().position(|arg| arg == "--probe-live-clap") {
        let (Some(bundle), Some(class_id)) = (args.get(index + 1), args.get(index + 2)) else {
            eprintln!("Usage: daw-ui --probe-live-clap BUNDLE.clap CLASS_ID");
            std::process::exit(2);
        };
        if let Err(error) = studio::probe_live_clap(
            std::path::Path::new(bundle),
            class_id,
            studio::Studio::negotiate_sample_rate(),
        ) {
            eprintln!("Live CLAP graph probe failed: {error}");
            std::process::exit(2);
        }
        return Ok(());
    }
    if let Some(index) = args
        .iter()
        .position(|arg| arg == "--probe-live-clap-instrument")
    {
        let (Some(bundle), Some(class_id)) = (args.get(index + 1), args.get(index + 2)) else {
            eprintln!("Usage: daw-ui --probe-live-clap-instrument BUNDLE.clap CLASS_ID");
            std::process::exit(2);
        };
        if let Err(error) = studio::probe_live_clap_instrument(
            std::path::Path::new(bundle),
            class_id,
            studio::Studio::negotiate_sample_rate(),
        ) {
            eprintln!("Live CLAP instrument graph probe failed: {error}");
            std::process::exit(2);
        }
        return Ok(());
    }
    if let Some(index) = args
        .iter()
        .position(|arg| arg == "--probe-live-vst3-instrument")
    {
        let Some(bundle) = args.get(index + 1) else {
            eprintln!("Usage: daw-ui --probe-live-vst3-instrument BUNDLE.vst3");
            std::process::exit(2);
        };
        if let Err(error) = studio::probe_live_clap_instrument(
            std::path::Path::new(bundle),
            "",
            studio::Studio::negotiate_sample_rate(),
        ) {
            eprintln!("Live VST3 instrument graph probe failed: {error}");
            std::process::exit(2);
        }
        return Ok(());
    }
    if let Some(index) = args.iter().position(|arg| arg == "--probe-live-vst3") {
        let Some(bundle) = args.get(index + 1) else {
            eprintln!("Usage: daw-ui --probe-live-vst3 BUNDLE.vst3");
            std::process::exit(2);
        };
        if let Err(error) = studio::probe_live_clap(
            std::path::Path::new(bundle),
            "",
            studio::Studio::negotiate_sample_rate(),
        ) {
            eprintln!("Live VST3 graph probe failed: {error}");
            std::process::exit(2);
        }
        return Ok(());
    }
    if let Some(index) = args.iter().position(|arg| arg == "--probe-live-lv2") {
        let (Some(bundle), Some(uri)) = (args.get(index + 1), args.get(index + 2)) else {
            eprintln!("Usage: daw-ui --probe-live-lv2 BUNDLE.lv2 PLUGIN_URI");
            std::process::exit(2);
        };
        if let Err(error) = studio::probe_live_clap(
            std::path::Path::new(bundle),
            uri,
            studio::Studio::negotiate_sample_rate(),
        ) {
            eprintln!("Live LV2 graph probe failed: {error}");
            std::process::exit(2);
        }
        return Ok(());
    }
    if let Some(index) = args
        .iter()
        .position(|arg| arg == "--probe-live-lv2-instrument")
    {
        let (Some(bundle), Some(uri)) = (args.get(index + 1), args.get(index + 2)) else {
            eprintln!("Usage: daw-ui --probe-live-lv2-instrument BUNDLE.lv2 PLUGIN_URI");
            std::process::exit(2);
        };
        if let Err(error) = studio::probe_live_clap_instrument(
            std::path::Path::new(bundle),
            uri,
            studio::Studio::negotiate_sample_rate(),
        ) {
            eprintln!("Live LV2 instrument graph probe failed: {error}");
            std::process::exit(2);
        }
        return Ok(());
    }
    if let Some(index) = args
        .iter()
        .position(|arg| arg == "--probe-live-lv2-timeout")
    {
        let (Some(bundle), Some(uri)) = (args.get(index + 1), args.get(index + 2)) else {
            eprintln!("Usage: daw-ui --probe-live-lv2-timeout BUNDLE.lv2 PLUGIN_URI");
            std::process::exit(2);
        };
        if let Err(error) = studio::probe_live_lv2_timeout(
            std::path::Path::new(bundle),
            uri,
            studio::Studio::negotiate_sample_rate(),
        ) {
            eprintln!("Live LV2 timeout probe failed: {error}");
            std::process::exit(2);
        }
        return Ok(());
    }
    if std::env::args().any(|arg| arg == "--probe-ui-rate") {
        println!(
            "Rusty chosen project sample rate: {} Hz",
            studio::Studio::negotiate_sample_rate()
        );
        return Ok(());
    }
    if std::env::args().any(|arg| arg == "--probe-recording") {
        if let Err(error) = studio::probe_live_capture() {
            eprintln!("Live capture probe failed: {error}");
            std::process::exit(2);
        }
        return Ok(());
    }
    if std::env::args().any(|arg| arg == "--probe-recording-writer") {
        if let Err(error) = studio::probe_synthetic_recording() {
            eprintln!("Synthetic recording probe failed: {error}");
            std::process::exit(2);
        }
        return Ok(());
    }
    if let Some(position) = std::env::args().position(|arg| arg == "--probe-midi") {
        let query = std::env::args().nth(position + 1);
        let input = midir::MidiInput::new("Rusty MIDI connection probe").unwrap_or_else(|e| {
            eprintln!("MIDI backend unavailable: {e}");
            std::process::exit(2);
        });
        let ports = input.ports();
        let mut selected = None;
        for (index, port) in ports.iter().enumerate() {
            if let Ok(name) = input.port_name(port) {
                println!("MIDI input [{index}]: {name}");
                if query.as_ref().is_some_and(|needle| name.contains(needle)) {
                    selected = Some(index);
                }
            }
        }
        if ports.is_empty() {
            eprintln!("No MIDI input ports available");
            std::process::exit(2);
        }
        if let Some(query) = query {
            let Some(index) = selected else {
                eprintln!("No MIDI input port matched: {query}");
                std::process::exit(2);
            };
            // Open and close the actual input port without saving MIDI traffic.
            let conn = input
                .connect(&ports[index], "Rusty MIDI probe", |_, _, _| {}, ())
                .unwrap_or_else(|e| {
                    eprintln!("MIDI input connection failed: {e}");
                    std::process::exit(2);
                });
            println!("MIDI input connection OK (no notes were captured)");
            drop(conn);
        }
        return Ok(());
    }
    if std::env::args().any(|arg| arg == "--probe-input") {
        use cpal::traits::{DeviceTrait, HostTrait};
        let rate = studio::Studio::negotiate_sample_rate();
        let host = cpal::host_from_id(cpal::HostId::PulseAudio).unwrap_or_else(|e| {
            eprintln!("PulseAudio input host: {e}");
            std::process::exit(2)
        });
        let devices = host.input_devices().unwrap_or_else(|e| {
            eprintln!("Microphone devices: {e}");
            std::process::exit(2)
        });
        let mut valid = 0;
        for device in devices {
            let name = device.to_string();
            match device.supported_input_configs() {
                Ok(configs) => {
                    for format in configs.filter(|c| {
                        c.min_sample_rate() <= rate
                            && c.max_sample_rate() >= rate
                            && matches!(
                                c.sample_format(),
                                cpal::SampleFormat::F32 | cpal::SampleFormat::I16
                            )
                    }) {
                        valid += 1;
                        println!(
                            "Record-capable: {name} • {} ch • {:?} @ {rate} Hz",
                            format.channels(),
                            format.sample_format()
                        );
                    }
                }
                Err(err) => eprintln!("Cannot inspect {name}: {err}"),
            }
        }
        if valid == 0 {
            eprintln!("No supported PulseAudio recording input at {rate} Hz");
            std::process::exit(2);
        }
        println!(
            "Input probe found {valid} compatible configurations (no microphone audio captured)"
        );
        return Ok(());
    }
    if std::env::args().any(|arg| arg == "--probe-transport") {
        use daw_engine::{
            AudioDriver, DriverConfig, EngineCommand, GraphBuilder, NodeSpec, driver::Backend,
        };
        use std::sync::atomic::Ordering;
        let sample_rate = std::env::var("RUSTIE_PROBE_RATE")
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(48_000);
        let _shared = daw_engine::process::shared_scope();
        let mut builder = GraphBuilder::new(sample_rate);
        builder.add_node(NodeSpec::master(900_000));
        let graph = builder.build().expect("silent master graph");
        let args = std::env::args().collect::<Vec<_>>();
        let requested = args
            .iter()
            .position(|arg| arg == "--probe-transport")
            .and_then(|index| args.get(index + 1))
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(128);
        let wait_ms = args
            .iter()
            .position(|arg| arg == "--probe-transport")
            .and_then(|i| args.get(i + 2))
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(1000)
            .clamp(200, 10_000);
        let probe_backend = match std::env::var("RUSTIE_PROBE_BACKEND")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "alsa" => Backend::Alsa,
            "jack" => Backend::Jack,
            _ => Backend::PulseAudio,
        };
        let probe_host = match probe_backend {
            Backend::Alsa => cpal::HostId::Alsa,
            Backend::Jack => cpal::HostId::Jack,
            _ => cpal::HostId::PulseAudio,
        };
        let config = DriverConfig {
            backend_preference: probe_backend,
            device_id: std::env::var("RUSTIE_PROBE_DEVICE")
                .ok()
                .map(|id| cpal::DeviceId::new(probe_host, id)),
            buffer_frames: requested,
            sample_rate,
            promote_realtime: false,
            ..DriverConfig::default()
        };
        let stream_open_started = std::time::Instant::now();
        let mut driver = match AudioDriver::start(graph, &config) {
            Ok(driver) => driver,
            Err(err) => {
                eprintln!("Silent transport probe failed: {err}");
                std::process::exit(2);
            }
        };
        let stream_open_ms = stream_open_started.elapsed().as_secs_f64() * 1000.0;
        let play_queued_at = std::time::Instant::now();
        let target = 4 * sample_rate as u64;
        driver
            .controller()
            .immediate(EngineCommand::Seek {
                project_frame: target,
            })
            .expect("Queue is initially empty");
        driver
            .controller()
            .immediate(EngineCommand::Play)
            .expect("Queue is initially empty");
        let first_play_ms = wait_for_probe_transport(wait_ms, || {
            driver.telemetry().project_frame.load(Ordering::Relaxed) > target
        })
        .map(|()| play_queued_at.elapsed().as_secs_f64() * 1000.0);
        std::thread::sleep(
            std::time::Duration::from_millis(wait_ms).saturating_sub(play_queued_at.elapsed()),
        );
        let t = driver.telemetry();
        let generated = t.project_frame.load(Ordering::Relaxed);
        let delay = t.predicted_playback_delay_us.load(Ordering::Relaxed);
        let callbacks = t.callbacks.load(Ordering::Relaxed);
        let rendered = t.rendered_frames.load(Ordering::Relaxed);
        println!(
            "Transport probe: device={}; callbacks={callbacks}; generated_frame={generated}; rendered_frames={rendered}; playback_delay_ms={:.2}; fixed_buffer={:?}; negotiated_buffer={:?}; callback_frames={}..={}",
            driver.info().device,
            delay as f64 / 1000.0,
            driver.info().requested_fixed_buffer_frames,
            driver.info().negotiated_buffer_frames,
            t.health.callback_frames_min.load(Ordering::Relaxed),
            t.health.callback_frames_max.load(Ordering::Relaxed),
        );
        println!(
            "Transport displayed frame after delay compensation: {}",
            generated.saturating_sub(delay.saturating_mul(sample_rate as u64) / 1_000_000)
        );
        if callbacks < 2 || generated < target + 1000 {
            eprintln!("Transport failed to advance after Play and Seek");
            std::process::exit(2);
        }
        let seek_target = u64::from(sample_rate);
        let seek_queued_at = std::time::Instant::now();
        driver
            .controller()
            .immediate(EngineCommand::Seek {
                project_frame: seek_target,
            })
            .expect("Single transport command fits in the queue");
        let seek_observed = wait_for_probe_transport(wait_ms, || {
            let frame = driver.telemetry().project_frame.load(Ordering::Relaxed);
            (seek_target..seek_target + u64::from(sample_rate)).contains(&frame)
        });
        let seek_ms = seek_queued_at.elapsed().as_secs_f64() * 1000.0;

        let stop_queued_at = std::time::Instant::now();
        let mut previous_frame = driver.telemetry().project_frame.load(Ordering::Relaxed);
        let mut previous_callbacks = driver.telemetry().callbacks.load(Ordering::Relaxed);
        driver
            .controller()
            .immediate(EngineCommand::Stop)
            .expect("Single transport command fits in the queue");
        let hold_observed = wait_for_probe_transport(wait_ms, || {
            let telemetry = driver.telemetry();
            let callbacks = telemetry.callbacks.load(Ordering::Relaxed);
            if callbacks == previous_callbacks {
                return false;
            }
            let frame = telemetry.project_frame.load(Ordering::Relaxed);
            let held = frame == previous_frame;
            previous_frame = frame;
            previous_callbacks = callbacks;
            held
        });
        let hold_ms = stop_queued_at.elapsed().as_secs_f64() * 1000.0;

        let resume_queued_at = std::time::Instant::now();
        driver
            .controller()
            .immediate(EngineCommand::Play)
            .expect("Single transport command fits in the queue");
        let resume_observed = wait_for_probe_transport(wait_ms, || {
            driver.telemetry().project_frame.load(Ordering::Relaxed) > previous_frame
        });
        let resume_ms = resume_queued_at.elapsed().as_secs_f64() * 1000.0;
        let (Some(play_ms), Some(()), Some(()), Some(())) =
            (first_play_ms, seek_observed, hold_observed, resume_observed)
        else {
            eprintln!(
                "Timed out waiting for a transport callback: play={first_play_ms:?}, seek={seek_observed:?}, hold={hold_observed:?}, resume={resume_observed:?}"
            );
            std::process::exit(2);
        };
        println!(
            "Transport callback timing: open_ms={stream_open_ms:.2}; play_ms={play_ms:.2}; seek_ms={seek_ms:.2}; stop_hold_ms={hold_ms:.2}; resume_ms={resume_ms:.2}"
        );
        // What the app now does on every Play: keep the open stream, swap in a
        // freshly compiled graph, then Seek + Play. Measure first advance.
        let mut warm_play_ms = Vec::new();
        for attempt in 0..20_u64 {
            let _ = driver.controller().immediate(EngineCommand::Stop);
            let mut builder = GraphBuilder::new(sample_rate);
            builder.add_node(NodeSpec::master(900_000));
            let graph = builder.build().expect("silent master graph");
            let target = (attempt + 2) * u64::from(sample_rate);
            let queued_at = std::time::Instant::now();
            if driver.replace_graph(graph).is_err() {
                eprintln!("Graph swap queue unexpectedly full");
                std::process::exit(2);
            }
            let controller = driver.controller();
            let _ = controller.immediate(EngineCommand::Seek {
                project_frame: target,
            });
            let _ = controller.immediate(EngineCommand::Play);
            match wait_for_probe_transport(wait_ms, || {
                driver.telemetry().project_frame.load(Ordering::Relaxed) > target
            }) {
                Some(()) => warm_play_ms.push(queued_at.elapsed().as_secs_f64() * 1000.0),
                None => {
                    eprintln!("Warm Play {attempt} did not advance within {wait_ms} ms");
                    std::process::exit(2);
                }
            }
            driver.controller().collect_retired();
        }
        let worst = warm_play_ms.iter().copied().fold(0.0_f64, f64::max);
        let mean = warm_play_ms.iter().sum::<f64>() / warm_play_ms.len() as f64;
        println!(
            "Warm Play over open stream: runs={}; mean_ms={mean:.2}; worst_ms={worst:.2}",
            warm_play_ms.len()
        );
        if worst > 100.0 {
            eprintln!("Warm Play exceeded the 100 ms budget");
            std::process::exit(3);
        }
        // Repeated click-to-seek while playing: the Arrangement seek barrier
        // must land without reopening the stream.
        let mut seek_ms = Vec::new();
        for attempt in 0..20_u64 {
            let target = (attempt % 7 + 1) * u64::from(sample_rate) / 2;
            let queued_at = std::time::Instant::now();
            if driver
                .controller()
                .seek_arrangement(target, 1_000 + attempt)
                .is_err()
            {
                eprintln!("Seek queue unexpectedly full");
                std::process::exit(2);
            }
            match wait_for_probe_transport(wait_ms, || {
                let telemetry = driver.telemetry();
                telemetry.arrangement_seek_revision.load(Ordering::Acquire) == 1_000 + attempt
                    && telemetry.project_frame.load(Ordering::Relaxed) > target
            }) {
                Some(()) => seek_ms.push(queued_at.elapsed().as_secs_f64() * 1000.0),
                None => {
                    eprintln!("Seek {attempt} did not land within {wait_ms} ms");
                    std::process::exit(2);
                }
            }
        }
        let worst_seek = seek_ms.iter().copied().fold(0.0_f64, f64::max);
        println!(
            "Repeated seek while playing: runs={}; worst_ms={worst_seek:.2}",
            seek_ms.len()
        );
        if worst_seek > 50.0 {
            eprintln!("Seek exceeded the 50 ms budget");
            std::process::exit(3);
        }
        let _ = driver.controller().immediate(EngineCommand::Stop);
        return Ok(());
    }
    if std::env::args().any(|arg| arg == "--probe-audio") {
        use daw_engine::{AudioDriver, DriverConfig, GraphBuilder, NodeSpec, driver::Backend};
        let _shared = daw_engine::process::shared_scope();
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::master(900_000));
        let graph = builder.build().expect("silent graph");
        let config = DriverConfig {
            backend_preference: Backend::PulseAudio,
            promote_realtime: false,
            ..DriverConfig::default()
        };
        match AudioDriver::start(graph, &config) {
            Ok(driver) => {
                std::thread::sleep(std::time::Duration::from_millis(180));
                let callbacks = driver
                    .telemetry()
                    .callbacks
                    .load(std::sync::atomic::Ordering::Relaxed);
                println!(
                    "Silent audio probe: {} / {}; callbacks={callbacks}; fixed_buffer={:?}; playback_delay_ms={:.1}",
                    driver.info().backend,
                    driver.info().device,
                    driver.info().requested_fixed_buffer_frames,
                    driver
                        .telemetry()
                        .predicted_playback_delay_us
                        .load(std::sync::atomic::Ordering::Relaxed) as f64
                        / 1000.0,
                );
                if callbacks == 0 {
                    std::process::exit(2);
                }
            }
            Err(err) => {
                eprintln!("Silent audio probe failed: {err}");
                std::process::exit(2);
            }
        }
        return Ok(());
    }
    if std::env::args().any(|arg| arg == "--smoke-audio") {
        studio::smoke_audio();
        return Ok(());
    }
    if let Some(index) = args.iter().position(|arg| arg == "--probe-soundfont") {
        let Some(path) = args.get(index + 1) else {
            eprintln!("Usage: daw-ui --probe-soundfont PATH.sf2");
            std::process::exit(2);
        };
        let rate = studio::Studio::negotiate_sample_rate();
        match studio::probe_soundfont(std::path::Path::new(path), rate) {
            Ok(peak) => println!("SoundFont probe OK: {} peak={peak:.6}", path),
            Err(error) => {
                eprintln!("SoundFont probe failed: {error}");
                std::process::exit(2);
            }
        }
        return Ok(());
    }
    // A review launcher can supply a saved project; the ordinary app opens
    // an empty project. --demo is the explicit example song and --session is
    // independent.
    let args = std::env::args_os().collect::<Vec<_>>();
    let initial_project = args
        .windows(2)
        .find(|pair| pair[0] == "--project")
        .map(|pair| std::path::PathBuf::from(&pair[1]));
    let initial_demo = initial_project.is_none() && args.iter().any(|arg| arg == "--demo");
    if let Some(index) = args.iter().position(|arg| arg == "--check-project") {
        let Some(path) = args.get(index + 1) else {
            eprintln!("Usage: daw-ui --check-project PATH");
            std::process::exit(2);
        };
        if let Err(error) = check_project_file(std::path::Path::new(path)) {
            eprintln!("Review preflight failed: {error}");
            std::process::exit(2);
        }
        return Ok(());
    }
    let title = format!("{} | Native Linux DAW", rusty_full_version());
    // Rusty opens as the small loading window and grows into the main window
    // (saved size or 1540 x 940) only when every startup stage is done.
    let native = eframe::NativeOptions {
        viewport: studio::RustyApp::boot_viewport(&title),
        centered: true,
        event_loop_builder: display_backend_hook(),
        ..Default::default()
    };
    eframe::run_native(
        &title,
        native,
        Box::new(move |cc| {
            file_drag::install(cc);
            Ok(Box::new(studio::RustyApp::new(
                cc,
                initial_project,
                initial_demo,
                process_start,
            )))
        }),
    )
}

#[cfg(test)]
mod display_backend_tests {
    use super::prefers_xwayland;
    use std::ffi::OsStr;

    #[test]
    fn x11_is_chosen_only_for_a_wayland_session_with_a_usable_x_server() {
        let chosen = |wayland: Option<&str>, display: Option<&str>, keep: Option<&str>, usable| {
            prefers_xwayland(
                wayland.map(OsStr::new),
                display.map(OsStr::new),
                keep.map(OsStr::new),
                || usable,
            )
        };
        let wayland = Some("wayland-0");
        assert!(chosen(wayland, Some(":0"), None, true));
        assert!(chosen(wayland, Some(":0"), Some("0"), true));
        assert!(!chosen(wayland, Some(":0"), Some("1"), true));
        assert!(!chosen(wayland, Some(":0"), None, false), "keep Wayland");
        assert!(!chosen(wayland, Some(""), None, true));
        assert!(!chosen(wayland, None, None, true));
        assert!(!chosen(None, Some(":0"), None, true), "winit picks X11");
    }
}

#[cfg(test)]
mod check_project_tests {
    use super::{check_project_file, load_checked_project};
    use std::path::{Path, PathBuf};

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../daw-core/tests/fixtures/projects")
    }

    /// A private copy under a `.rusty` name, so no test touches a real project.
    fn copy_as_rusty(name: &str, bytes: &[u8]) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after 1970")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("rusty-check-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create test folder");
        let path = dir.join(format!("{name}.rusty"));
        std::fs::write(&path, bytes).expect("write test copy");
        path
    }

    #[test]
    fn every_historical_fixture_passes_the_app_loading_step() {
        let mut seen = 0;
        for entry in std::fs::read_dir(fixtures()).expect("fixture folder") {
            let path = entry.expect("fixture entry").path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if !name.ends_with(".slate.json") {
                continue;
            }
            seen += 1;
            let copy = copy_as_rusty(&name, &std::fs::read(&path).expect("read fixture"));
            load_checked_project(&copy).unwrap_or_else(|error| panic!("{name}: {error}"));
        }
        assert!(seen >= 5, "expected the historical fixtures, found {seen}");
    }

    #[test]
    fn a_damaged_file_is_refused_and_its_bytes_are_kept() {
        let mut bytes = std::fs::read(fixtures().join("v21-current.slate.json")).expect("fixture");
        let gain = b"\"gain\": 0.6000000238418579,";
        let at = bytes
            .windows(gain.len())
            .position(|window| window == gain)
            .expect("gain in fixture");
        bytes.splice(at..at + gain.len(), b"\"gain\": 1e39,".iter().copied());
        let path = copy_as_rusty("damaged", &bytes);
        assert!(load_checked_project(&path).is_err(), "out-of-range number");
        assert!(
            check_project_file(&path).is_err(),
            "check must refuse it too"
        );
        assert_eq!(std::fs::read(&path).expect("reread"), bytes);
    }

    #[test]
    fn checking_an_old_file_never_rewrites_it() {
        let original = std::fs::read(fixtures().join("v1-current.slate.json")).expect("fixture");
        let path = copy_as_rusty("old", &original);
        load_checked_project(&path).expect("old file loads");
        let _ = check_project_file(&path);
        assert_eq!(std::fs::read(&path).expect("reread"), original);
    }
}
