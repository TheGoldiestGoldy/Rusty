// SPDX-License-Identifier: GPL-3.0-or-later
//! Private-server regressions for duplex routing, startup and teardown.
#![cfg(feature = "native-pipewire")]

use daw_engine::{
    AudioDriver, DriverConfig, EngineCommand, GraphBuilder, NodeSpec, Source,
    driver::Backend,
    driver_pipewire::{MAX_DUPLEX_FRAMES, NativeDuplex},
};
use pipewire::{context::ContextRc, main_loop::MainLoopRc, properties::properties, spa, sys};
use std::{
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

#[cfg(feature = "rt-guard")]
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

fn check_filter_buffer_health(filter: &NativeDuplex) {
    assert!(!filter.invalid_output(), "invalid PipeWire output mapping");
    #[cfg(feature = "rt-guard")]
    assert!(
        !filter.allocation_violation(),
        "allocation or deallocation in the PipeWire process trampoline"
    );
}

struct Daemon(Child, std::path::PathBuf);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

fn open_once(
    remote: &Path,
    rate: u32,
    frames: u32,
    fixed: bool,
) -> Result<(u64, Duration), String> {
    let event_loop = MainLoopRc::new(None).map_err(|e| e.to_string())?;
    let mut builder = GraphBuilder::new(rate);
    builder.add_node(NodeSpec::master(1));
    let graph = builder.build().map_err(|e| format!("{e:?}"))?;
    let (filter, _controller, _capture, timing) =
        NativeDuplex::open(event_loop.clone(), remote, graph, frames, fixed)?;
    let stop = event_loop.clone();
    let timer = event_loop.loop_().add_timer(move |_| stop.quit());
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        timer
            .update_timer(Some(Duration::from_millis(5)), None)
            .into_result()
            .map_err(|e| e.to_string())?;
        event_loop.run();
        if filter.startup_error() {
            return Err("PipeWire filter entered an asynchronous startup error".into());
        }
        if filter.callback_observed() {
            if filter.incompatible_rate() {
                return Err("incompatible graph rate".into());
            }
            let first = timing.elapsed().ok_or("missing callback timestamp")?;
            if fixed && filter.quantum() != u64::from(frames) {
                return Err(format!(
                    "fixed quantum negotiated as {} frames",
                    filter.quantum()
                ));
            }
            check_filter_buffer_health(&filter);
            return Ok((filter.quantum(), first));
        }
    }
    Err("no callback before deadline".into())
}

fn private_daemon(label: &str, graph_modules: &str, clock: &str) -> (Daemon, PathBuf) {
    let path = std::env::temp_dir().join(format!("rusty-25b-{}-{label}", std::process::id()));
    std::fs::create_dir(&path).unwrap();
    let config = path.join("pipewire.conf");
    let config_text = r#"
context.properties = { core.daemon = true core.name = rusty-private-pipewire support.dbus = false default.clock.rate = 48000 CLOCK_PROPERTIES }
context.spa-libs = { support.* = support/libspa-support }
context.modules = [ { name = libpipewire-module-protocol-native } { name = libpipewire-module-access } { name = libpipewire-module-spa-node-factory } GRAPH_MODULES { name = libpipewire-module-link-factory } ]
context.objects = [ { factory = spa-node-factory args = { factory.name = support.node.driver node.name = Dummy-Driver node.group = pipewire.dummy priority.driver = 200000 } } ]
"#;
    std::fs::write(
        &config,
        config_text
            .replace("GRAPH_MODULES", graph_modules)
            .replace("CLOCK_PROPERTIES", clock),
    )
    .unwrap();
    let child = Command::new("pipewire")
        .arg("-c")
        .arg(&config)
        .env("XDG_RUNTIME_DIR", &path)
        .env("PIPEWIRE_RUNTIME_DIR", &path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let daemon = Daemon(child, path.clone());
    let socket = path.join("rusty-private-pipewire");
    let deadline = Instant::now() + Duration::from_secs(3);
    while !socket.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(socket.exists(), "private PipeWire socket did not appear");
    (daemon, socket)
}

fn check_rejected_startup() {
    // The core accepts clients, but cannot create the exported client node.
    let (_daemon, socket) = private_daemon("reject", "", "default.clock.quantum = 256");
    let fd_count = || std::fs::read_dir("/proc/self/fd").unwrap().count();
    let before = fd_count();
    for _ in 0..3 {
        let event_loop = MainLoopRc::new(None).unwrap();
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::master(1));
        let (filter, _controller, _capture, timing) = NativeDuplex::open(
            event_loop.clone(),
            &socket,
            builder.build().unwrap(),
            128,
            true,
        )
        .expect("connected remote must accept the initial asynchronous open");
        let stop = event_loop.clone();
        let timer = event_loop.loop_().add_timer(move |_| stop.quit());
        let deadline = Instant::now() + Duration::from_secs(2);
        while !filter.startup_error() && Instant::now() < deadline {
            timer
                .update_timer(Some(Duration::from_millis(5)), None)
                .into_result()
                .unwrap();
            event_loop.run();
        }
        assert!(filter.startup_error(), "no asynchronous filter rejection");
        assert!(!filter.callback_observed());
        assert_eq!(filter.quantum(), 0);
        check_filter_buffer_health(&filter);
        drop(filter);
        assert!(timing.elapsed().is_none());
    }
    let after = fd_count();
    assert_eq!(after, before);
    println!("connected startup rejection: 3 opens, zero callbacks, FDs {before} -> {after}");
}

fn wait_for_child(mut child: Child, label: &str, timeout: Duration, mut tick: impl FnMut()) {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "{label} exited with {status}");
            return;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{label} deadline");
        }
        tick();
    }
}

fn check_oversized_quantum_recovery() {
    use std::sync::atomic::Ordering::Relaxed;

    const SUPPORTED: u64 = 256;
    const OVERSIZED: u64 = 4096;
    let (_daemon, remote) = private_daemon(
        "recovery",
        "{ name = libpipewire-module-client-node } { name = libpipewire-module-metadata }",
        "default.clock.quantum = 256 default.clock.min-quantum = 256 default.clock.max-quantum = 4096 default.clock.quantum-limit = 8192",
    );
    let event_loop = MainLoopRc::new(None).unwrap();
    let context = ContextRc::new(&event_loop, None).unwrap();
    let fd = UnixStream::connect(&remote).unwrap().into();
    let core = context.connect_fd_rc(fd, None).unwrap();
    let _source = SignalFilter::new(&core, true);
    let sink = SignalFilter::new(&core, false);
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        ))
        .add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (filter, mut controller, _capture, _timing) = NativeDuplex::open(
        event_loop.clone(),
        &remote,
        builder.build().unwrap(),
        SUPPORTED as u32,
        false,
    )
    .unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let stop = event_loop.clone();
    let timer = event_loop.loop_().add_timer(move |_| stop.quit());
    let tick = || {
        timer
            .update_timer(Some(Duration::from_millis(5)), None)
            .into_result()
            .unwrap();
        event_loop.run();
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    while (!filter.callback_observed() || filter.node_id() == u32::MAX) && Instant::now() < deadline
    {
        tick();
    }
    assert_eq!(filter.quantum(), SUPPORTED, "initial quantum negotiation");
    let node_id = filter.node_id();
    assert_ne!(node_id, u32::MAX, "duplex node registration deadline");
    for (from, to) in [
        ("Rusty-test-source:one", "Rusty:in_1"),
        ("Rusty-test-source:two", "Rusty:in_2"),
        ("Rusty:out_FL", "Rusty-test-sink:one"),
        ("Rusty:out_FR", "Rusty-test-sink:two"),
    ] {
        let link = Command::new("pw-link")
            .args([from, to])
            .env("PIPEWIRE_REMOTE", &remote)
            .spawn()
            .unwrap();
        wait_for_child(link, "recovery fixture link", Duration::from_secs(2), tick);
    }
    // SAFETY: the retained filter owns this userdata and only the atomics are read here.
    let sink_data = unsafe { &*sink.data };
    let deadline = Instant::now() + Duration::from_secs(2);
    while sink_data.good_blocks.load(Relaxed) < 3 && Instant::now() < deadline {
        tick();
    }
    let initial_blocks = sink_data.good_blocks.load(Relaxed);
    assert!(initial_blocks >= 3, "initial stereo playback deadline");
    check_filter_buffer_health(&filter);

    let force_quantum = |frames: u64| {
        let metadata = Command::new("pw-metadata")
            .args(["-n", "settings", "0", "clock.force-quantum"])
            .arg(frames.to_string())
            .env("PIPEWIRE_REMOTE", &remote)
            .stdout(Stdio::null())
            .spawn()
            .expect("pw-metadata available to control the private fixture");
        wait_for_child(
            metadata,
            "force private quantum",
            Duration::from_secs(2),
            tick,
        );
    };
    let initial_callbacks = sink_data.oversized_callbacks.load(Relaxed);
    let initial_recycles = filter.unsupported_output_recycles();
    force_quantum(OVERSIZED);
    let deadline = Instant::now() + Duration::from_secs(8);
    while (filter.quantum() != OVERSIZED
        || filter.unsupported_output_recycles() < initial_recycles + 32
        || sink_data.oversized_callbacks.load(Relaxed) < initial_callbacks + 3)
        && Instant::now() < deadline
    {
        tick();
    }
    assert_eq!(filter.quantum(), OVERSIZED, "oversized quantum negotiation");
    assert_eq!(filter.node_id(), node_id);
    let recycles = filter.unsupported_output_recycles() - initial_recycles;
    let oversized_callbacks = sink_data.oversized_callbacks.load(Relaxed) - initial_callbacks;
    assert!(
        recycles >= 32,
        "only {recycles} unsupported output pairs were recycled; invalid_output={}, sink_callbacks={oversized_callbacks}, state={}",
        filter.invalid_output(),
        filter.state()
    );
    assert!(oversized_callbacks >= 3);
    assert_eq!(sink_data.oversized_nonzero.load(Relaxed), 0);
    check_filter_buffer_health(&filter);

    let pre_recovery_blocks = sink_data.good_blocks.load(Relaxed);
    force_quantum(SUPPORTED);
    let deadline = Instant::now() + Duration::from_secs(2);
    while (filter.quantum() != SUPPORTED
        || sink_data.good_blocks.load(Relaxed) < pre_recovery_blocks + 3)
        && Instant::now() < deadline
    {
        tick();
    }
    assert_eq!(filter.quantum(), SUPPORTED, "recovered quantum negotiation");
    assert_eq!(filter.node_id(), node_id);
    let recovered_blocks = sink_data.good_blocks.load(Relaxed) - pre_recovery_blocks;
    assert!(
        recovered_blocks >= 3,
        "only {recovered_blocks} new stereo blocks after recovery"
    );
    assert_eq!(sink_data.oversized_nonzero.load(Relaxed), 0);
    check_filter_buffer_health(&filter);
    println!(
        "same-filter recovery: node {node_id}, {SUPPORTED} -> {OVERSIZED} -> {SUPPORTED} frames, {initial_blocks} initial stereo blocks, {recycles} recycled output pairs, {oversized_callbacks} oversized sink callbacks with no nonzero samples, {recovered_blocks} new stereo blocks after recovery"
    );
}

#[test]
#[ignore = "starts private PipeWire daemons"]
fn private_filter_lifecycle() {
    const CHILD: &str = "RUSTY_PRIVATE_PIPEWIRE_FIXTURE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let absent = std::env::temp_dir().join(format!("rusty-no-remote-{}", std::process::id()));
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "private_filter_lifecycle",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("PIPEWIRE_REMOTE", &absent)
            .spawn()
            .unwrap();
        wait_for_child(
            child,
            "private isolation fixture",
            Duration::from_secs(30),
            || std::thread::sleep(Duration::from_millis(5)),
        );
        return;
    }
    pipewire::init();
    let (_daemon, socket) = private_daemon(
        "duplex",
        "{ name = libpipewire-module-client-node }",
        "default.clock.quantum = 256",
    );
    let path = socket.parent().unwrap();
    let inherited = PathBuf::from(std::env::var_os("PIPEWIRE_REMOTE").unwrap());
    assert!(!inherited.exists());
    let remote = socket.as_path();
    assert!(open_once(&path.join("missing"), 48_000, 128, true).is_err());
    let warmup = open_once(remote, 48_000, 256, false).expect("adaptive warm-up filter");
    assert_eq!(warmup.0, 256, "adaptive quantum on the private daemon");
    assert_eq!(
        open_once(remote, 44_100, 256, false).unwrap_err(),
        "incompatible graph rate"
    );
    println!(
        "private graph opened with an inherited nonexistent PIPEWIRE_REMOTE override and rejected a mismatched clock"
    );
    check_rejected_startup();
    check_oversized_quantum_recovery();
    {
        let event_loop = MainLoopRc::new(None).unwrap();
        let context = ContextRc::new(&event_loop, None).unwrap();
        let fd = UnixStream::connect(remote).unwrap().into();
        let core = context.connect_fd_rc(fd, None).unwrap();
        let source = SignalFilter::new(&core, true);
        let sink = SignalFilter::new(&core, false);
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::audio(
                1,
                Source::Tone {
                    frequency_hz: 440.0,
                    phase: 0.0,
                },
            ))
            .add_node(NodeSpec::master(2));
        builder.route(1, 2, 1.0);
        let (filter, mut controller, capture, timing) = NativeDuplex::open(
            event_loop.clone(),
            remote,
            builder.build().unwrap(),
            128,
            true,
        )
        .unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let stop = event_loop.clone();
        let timer = event_loop.loop_().add_timer(move |_| stop.quit());
        let tick = || {
            timer
                .update_timer(Some(Duration::from_millis(5)), None)
                .into_result()
                .unwrap();
            event_loop.run();
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        while (filter.node_id() == u32::MAX || !filter.callback_observed())
            && !filter.startup_error()
            && Instant::now() < deadline
        {
            tick();
        }
        assert_ne!(
            filter.node_id(),
            u32::MAX,
            "filter node registration deadline"
        );
        assert!(
            !filter.startup_error(),
            "private duplex filter startup failed"
        );
        assert!(filter.callback_observed(), "first callback deadline");
        assert!(timing.elapsed().is_some(), "first callback timestamp");
        assert_eq!(filter.quantum(), 128, "fixed quantum negotiation");
        let dump_path = path.join("graph.json");
        let dump = Command::new("pw-dump")
            .arg("-N")
            .env("PIPEWIRE_REMOTE", remote)
            .stdout(std::fs::File::create(&dump_path).unwrap())
            .spawn()
            .expect("pw-dump available for private graph verification");
        wait_for_child(dump, "pw-dump", Duration::from_secs(2), tick);
        let dump: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(dump_path).unwrap()).unwrap();
        let node = dump
            .iter()
            .find(|node| node["id"].as_u64() == Some(u64::from(filter.node_id())))
            .expect("Rusty node in the private graph");
        let props = &node["info"]["props"];
        assert_eq!(props["media.role"], "Production");
        assert_eq!(props["node.latency"], "128/48000");
        assert_eq!(props["node.lock-quantum"], true);
        assert_eq!(props["node.force-quantum"], 128);
        for (from, to) in [
            ("Rusty-test-source:one", "Rusty:in_1"),
            ("Rusty-test-source:two", "Rusty:in_2"),
            ("Rusty:out_FL", "Rusty-test-sink:one"),
            ("Rusty:out_FR", "Rusty-test-sink:two"),
        ] {
            let link = Command::new("pw-link")
                .arg(from)
                .arg(to)
                .env("PIPEWIRE_REMOTE", remote)
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            wait_for_child(
                link,
                &format!("link {from} -> {to}"),
                Duration::from_secs(2),
                tick,
            );
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while (capture.next_index() < 128
            || unsafe {
                (*sink.data)
                    .good_blocks
                    .load(std::sync::atomic::Ordering::Relaxed)
            } < 3)
            && Instant::now() < deadline
        {
            tick();
        }
        let mut cursor = 0;
        println!(
            "debug: quantum={} incompatible={} state={} timing={:?} index={} source/sink_blocks={}",
            filter.quantum(),
            filter.incompatible_rate(),
            filter.state(),
            timing.elapsed(),
            capture.next_index(),
            unsafe {
                (*sink.data)
                    .good_blocks
                    .load(std::sync::atomic::Ordering::Relaxed)
            }
        );
        let frame = capture.take(&mut cursor);
        assert_eq!((frame.left, frame.right), (0.125, -0.375));
        let blocks = unsafe {
            (*sink.data)
                .good_blocks
                .load(std::sync::atomic::Ordering::Relaxed)
        };
        assert!(blocks >= 3, "only {blocks} nonzero stereo output blocks");
        assert!(!filter.incompatible_rate());
        check_filter_buffer_health(&filter);
        println!("private duplex: distinct stereo captured; {blocks} nonzero stereo output blocks");
        drop(filter);
        drop(sink);
        drop(source);
    }
    let count = || std::fs::read_dir("/proc/self/fd").unwrap().count();
    let before = count();
    let mut measurements = Vec::new();
    for _ in 0..50 {
        measurements
            .push(open_once(remote, 48_000, 128, true).expect("filter callback before deadline"));
    }
    let after = count();
    measurements.sort_by_key(|x| x.1);
    println!(
        "warm-up {warmup:?}; 50 filters: quantum {}..{}; first callback median {:?}, max {:?}; FDs {before} -> {after}",
        measurements.iter().map(|x| x.0).min().unwrap(),
        measurements.iter().map(|x| x.0).max().unwrap(),
        measurements[25].1,
        measurements[49].1
    );
    assert_eq!(before, after);
}

// Private test nodes used to drive and inspect the Rusty filter. Their callbacks
// touch only their own ports and atomics; no host devices are involved.
struct SignalData {
    source: bool,
    ports: [std::sync::atomic::AtomicPtr<std::ffi::c_void>; 2],
    good_blocks: std::sync::atomic::AtomicU64,
    oversized_callbacks: std::sync::atomic::AtomicU64,
    oversized_nonzero: std::sync::atomic::AtomicU64,
    monitored_blocks: std::sync::atomic::AtomicU64,
}

/// The caller must own the live, dequeued buffer until after the final sample access.
unsafe fn signal_samples(
    buffer: *mut sys::pw_buffer,
    bytes: u32,
    source: bool,
) -> Option<(*mut f32, usize)> {
    // SAFETY: PipeWire keeps the descriptors live while the buffer is dequeued.
    let plane = unsafe {
        let buffer = (*buffer).buffer.as_ref()?;
        if buffer.n_datas != 1 {
            return None;
        }
        buffer.datas.as_ref().copied()?
    };
    if bytes == 0 || plane.data.is_null() || plane.maxsize == 0 {
        return None;
    }
    // SAFETY: the chunk belongs to the dequeued plane. Copy it for inspection.
    let chunk = unsafe { plane.chunk.as_ref().copied()? };
    let (offset, bytes) = if source {
        (0, bytes)
    } else {
        let invalid = spa::sys::SPA_CHUNK_FLAG_CORRUPTED | spa::sys::SPA_CHUNK_FLAG_EMPTY;
        if chunk.stride != size_of::<f32>() as i32 || chunk.flags as u32 & invalid != 0 {
            return None;
        }
        (chunk.offset % plane.maxsize, bytes.min(chunk.size))
    };
    if bytes == 0
        || !bytes.is_multiple_of(size_of::<f32>() as u32)
        || bytes > plane.maxsize - offset
    {
        return None;
    }
    let samples = plane
        .data
        .cast::<u8>()
        .wrapping_add(offset as usize)
        .cast::<f32>();
    if !samples.is_aligned() {
        return None;
    }
    if source {
        // SAFETY: the source owns this writable chunk until queueing the buffer.
        unsafe {
            plane.chunk.write(spa::sys::spa_chunk {
                offset: 0,
                size: bytes,
                stride: size_of::<f32>() as i32,
                flags: 0,
            });
        }
    }
    Some((samples, bytes as usize / size_of::<f32>()))
}

unsafe extern "C" fn signal_process(
    data: *mut std::ffi::c_void,
    pos: *mut pipewire::spa::sys::spa_io_position,
) {
    use std::sync::atomic::Ordering;
    if data.is_null() || pos.is_null() {
        return;
    }
    // SAFETY: the owner retains userdata for the lifetime of the filter.
    let data = unsafe { &*data.cast::<SignalData>() };
    // SAFETY: PipeWire supplies this clock snapshot for the current callback.
    let frames = unsafe { (*pos).clock.duration };
    if frames == 0 || frames > 4096 {
        return;
    }
    let oversized = frames > MAX_DUPLEX_FRAMES as u64;
    let mut matched = true;
    let mut monitored = !data.source && !oversized;
    for (channel, level) in [0.125_f32, -0.375].into_iter().enumerate() {
        let port = data.ports[channel].load(Ordering::Relaxed);
        if port.is_null() {
            matched = false;
            monitored = false;
            continue;
        }
        // SAFETY: this callback owns the port buffer until it queues it below.
        let buffer = unsafe { pipewire::sys::pw_filter_dequeue_buffer(port) };
        if buffer.is_null() {
            matched = false;
            monitored = false;
            continue;
        }
        let bytes = (frames as usize * size_of::<f32>()) as u32;
        // SAFETY: the buffer stays dequeued until after the sample accesses below.
        if let Some((samples, count)) = unsafe { signal_samples(buffer, bytes, data.source) } {
            matched &= count == frames as usize;
            for i in 0..count {
                // SAFETY: signal_samples validated the aligned span in the dequeued plane.
                unsafe {
                    if data.source {
                        samples.add(i).write(level);
                    } else if oversized {
                        if samples.add(i).read() != 0.0 {
                            data.oversized_nonzero.fetch_add(1, Ordering::Relaxed);
                            break;
                        }
                    } else {
                        let sample = samples.add(i).read();
                        matched &= sample.abs() > 0.00001;
                        monitored &= (sample - level).abs() < 0.00001;
                    }
                }
            }
        } else {
            matched = false;
            monitored = false;
        }
        // SAFETY: returns the buffer after its final sample access.
        unsafe { pipewire::sys::pw_filter_queue_buffer(port, buffer) };
    }
    if monitored {
        data.monitored_blocks.fetch_add(1, Ordering::Relaxed);
    }
    if oversized && !data.source {
        data.oversized_callbacks.fetch_add(1, Ordering::Relaxed);
    } else if matched {
        data.good_blocks.fetch_add(1, Ordering::Relaxed);
    }
}

static SIGNAL_EVENTS: pipewire::sys::pw_filter_events = pipewire::sys::pw_filter_events {
    version: pipewire::sys::PW_VERSION_FILTER_EVENTS,
    destroy: None,
    state_changed: None,
    io_changed: None,
    param_changed: None,
    add_buffer: None,
    remove_buffer: None,
    process: Some(signal_process),
    drained: None,
    command: None,
};

struct SignalFilter {
    raw: *mut pipewire::sys::pw_filter,
    data: *mut SignalData,
    hook: *mut pipewire::spa::sys::spa_hook,
    _core: pipewire::core::CoreRc,
}
impl Drop for SignalFilter {
    fn drop(&mut self) {
        // SAFETY: destruction quiesces callbacks before registered raw storage
        // is reclaimed at the exact addresses used during listener registration.
        unsafe {
            pipewire::sys::pw_filter_destroy(self.raw);
            drop(Box::from_raw(self.data));
            drop(Box::from_raw(self.hook));
        }
    }
}
impl SignalFilter {
    fn new(core: &pipewire::core::CoreRc, source: bool) -> Self {
        use pipewire::sys;
        use std::{ptr, sync::atomic::Ordering};
        let name = if source {
            "Rusty-test-source"
        } else {
            "Rusty-test-sink"
        };
        let props = properties! { "node.name" => name, "node.always-process" => "true",
        "media.class" => if source { "Audio/Source" } else { "Audio/Sink" } };
        // SAFETY: core is live; ownership of properties passes to PipeWire.
        let raw = unsafe {
            sys::pw_filter_new(
                core.as_raw_ptr(),
                c"Rusty signal fixture".as_ptr(),
                props.into_raw(),
            )
        };
        assert!(!raw.is_null());
        let data = Box::new(SignalData {
            source,
            ports: Default::default(),
            good_blocks: Default::default(),
            oversized_callbacks: Default::default(),
            oversized_nonzero: Default::default(),
            monitored_blocks: Default::default(),
        });
        // SAFETY: the C listener registration initializes this plain hook storage.
        let hook: Box<pipewire::spa::sys::spa_hook> = Box::new(unsafe { std::mem::zeroed() });
        let data = Box::into_raw(data);
        let hook = Box::into_raw(hook);
        // SAFETY: hook, userdata and static event table outlive the filter.
        unsafe { sys::pw_filter_add_listener(raw, hook, &SIGNAL_EVENTS, data.cast()) };
        let filter = Self {
            raw,
            data,
            hook,
            _core: core.clone(),
        };
        for (i, name) in ["one", "two"].into_iter().enumerate() {
            let props = properties! { "format.dsp" => "32 bit float mono audio", "port.name" => name,
            "audio.channel" => ["FL", "FR"][i] };
            // SAFETY: filter is inactive and owns the resulting port and properties.
            let port = unsafe {
                sys::pw_filter_add_port(
                    raw,
                    if source {
                        sys::PW_DIRECTION_OUTPUT
                    } else {
                        sys::PW_DIRECTION_INPUT
                    },
                    sys::pw_filter_port_flags_PW_FILTER_PORT_FLAG_MAP_BUFFERS,
                    16,
                    props.into_raw(),
                    ptr::null_mut(),
                    0,
                )
            };
            assert!(!port.is_null());
            unsafe { (*filter.data).ports[i].store(port, Ordering::Relaxed) };
        }
        // SAFETY: filter and ports have been initialized before activation.
        assert_eq!(
            unsafe {
                sys::pw_filter_connect(
                    raw,
                    sys::pw_filter_flags_PW_FILTER_FLAG_RT_PROCESS,
                    ptr::null_mut(),
                    0,
                )
            },
            0
        );
        filter
    }
}

fn tone_graph() -> daw_engine::AudioGraph {
    let mut graph = GraphBuilder::new(48_000);
    graph
        .add_node(NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        ))
        .add_node(NodeSpec::master(2));
    graph.route(1, 2, 1.0);
    graph.build().unwrap()
}

fn boot_driver(
    graph: daw_engine::AudioGraph,
    config: &DriverConfig,
    loop_: &MainLoopRc,
) -> AudioDriver {
    std::thread::scope(|scope| {
        let handle = scope.spawn(|| AudioDriver::start(graph, config));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !handle.is_finished() && Instant::now() < deadline {
            loop_
                .loop_()
                .iterate(pipewire::loop_::Timeout::Finite(Duration::from_millis(5)));
        }
        assert!(handle.is_finished(), "audio driver startup deadline");
        handle.join().unwrap().unwrap()
    })
}

fn wait_for_audio(loop_: &MainLoopRc, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !condition() && Instant::now() < deadline {
        loop_
            .loop_()
            .iterate(pipewire::loop_::Timeout::Finite(Duration::from_millis(5)));
    }
    assert!(condition(), "audio did not arrive before the test deadline");
}

#[test]
#[ignore = "starts private PipeWire and PulseAudio daemons"]
fn private_app_driver() {
    use std::{io::Read, sync::atomic::Ordering::Relaxed};
    const CHILD: &str = "RUSTY_PRIVATE_APP_DRIVER_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let runtime = std::env::temp_dir().join(format!("rusty-pulse-app-{}", std::process::id()));
        std::fs::create_dir(&runtime).unwrap();
        let socket = runtime.join("native");
        let pulse = Command::new("pulseaudio")
            .args([
                "--daemonize=no",
                "--exit-idle-time=-1",
                "--use-pid-file=no",
                "-n",
                "--load=module-null-sink sink_name=rusty_private rate=48000 channels=2",
            ])
            .arg(format!(
                "--load=module-native-protocol-unix socket={} auth-anonymous=1",
                socket.display()
            ))
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("PULSE_RUNTIME_PATH", &runtime)
            .env("PULSE_STATE_PATH", &runtime)
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={}/no-bus", runtime.display()),
            )
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let _pulse = Daemon(pulse, runtime.clone());
        let deadline = Instant::now() + Duration::from_secs(3);
        while !socket.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(socket.exists(), "private Pulse socket did not appear");
        let alsa_conf = runtime.join("alsa.conf");
        std::fs::write(&alsa_conf, "pcm.!default { type null }\n").unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "private_app_driver", "--nocapture"])
            .env(CHILD, "1")
            .env("PULSE_SERVER", format!("unix:{}", socket.display()))
            .env("PIPEWIRE_REMOTE", runtime.join("no-inherited-remote"))
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("ALSA_CONFIG_PATH", alsa_conf)
            .spawn()
            .unwrap();
        wait_for_child(
            child,
            "private app driver fixture",
            Duration::from_secs(22),
            || {
                std::thread::sleep(Duration::from_millis(5));
            },
        );
        return;
    }
    let (_daemon, remote) = private_daemon(
        "app",
        "{ name = libpipewire-module-client-node }",
        "default.clock.quantum = 256",
    );
    let loop_ = MainLoopRc::new(None).unwrap();
    let context = ContextRc::new(&loop_, None).unwrap();
    let core = context
        .connect_fd_rc(UnixStream::connect(&remote).unwrap().into(), None)
        .unwrap();
    let source = SignalFilter::new(&core, true);
    let sink = SignalFilter::new(&core, false);
    // SAFETY: the retained fixture owns this userdata and only the atomics are read here.
    let sink_data = unsafe { &*sink.data };
    let mut config = DriverConfig {
        backend_preference: Backend::PipeWire,
        promote_realtime: false,
        ..DriverConfig::default()
    };
    config.pipewire.remote = Some(remote.clone());
    config.pipewire.output = Some("Rusty-test-sink".into());
    config.pipewire.input = Some("Rusty-test-source".into());
    assert!(config.pipewire.reachable());
    let mut driver = boot_driver(tone_graph(), &config, &loop_);
    assert_eq!(
        driver.info().backend,
        "PipeWire",
        "{:?}",
        driver.fallback_reason()
    );
    assert!(driver.startup_to_first_callback().is_some());
    assert_eq!(driver.info().requested_fixed_buffer_frames, None);
    driver.controller().immediate(EngineCommand::Play).unwrap();
    wait_for_audio(&loop_, || sink_data.good_blocks.load(Relaxed) > 2);
    let capture = driver.pipewire_capture().unwrap();
    wait_for_audio(&loop_, || capture.available());
    let ring = capture.monitor();
    let frame = ring.frame_at(ring.next_index() - 1).unwrap();
    assert_eq!((frame.left, frame.right), (0.125, -0.375));

    let mut monitor = GraphBuilder::new(48_000);
    monitor
        .add_node(NodeSpec::audio(
            1,
            Source::PipeWireInput {
                capture: config.pipewire.capture.clone(),
                channels: Some(daw_core::RecordInputChannels::Stereo),
                cursor: ring.next_index(),
                fallback: Default::default(),
                fallback_cursor: Default::default(),
            },
        ))
        .add_node(NodeSpec::master(2));
    monitor.route(1, 2, 1.0);
    assert!(driver.replace_graph(monitor.build().unwrap()).is_ok());
    driver
        .controller()
        .immediate(EngineCommand::SetMonitoring(true))
        .unwrap();
    wait_for_audio(&loop_, || sink_data.monitored_blocks.load(Relaxed) > 2);
    assert!(!driver.telemetry().health.device_lost.load(Relaxed));
    let mut take = config.pipewire.capture.arm().unwrap();
    drop(source);
    wait_for_audio(&loop_, || !config.pipewire.capture.available());
    wait_for_audio(&loop_, || {
        matches!(
            take.read(false),
            daw_engine::driver_pipewire::PipeWireTakeSample::Interrupted
        )
    });
    assert!(!driver.telemetry().health.device_lost.load(Relaxed));
    drop(driver);

    let before = sink_data.good_blocks.load(Relaxed);
    config.pipewire.fixed_quantum = true;
    let mut driver = boot_driver(tone_graph(), &config, &loop_);
    assert_eq!(
        driver.info().backend,
        "PipeWire",
        "{:?}",
        driver.fallback_reason()
    );
    driver.controller().immediate(EngineCommand::Play).unwrap();
    wait_for_audio(&loop_, || sink_data.good_blocks.load(Relaxed) > before + 2);
    assert_eq!(
        driver.info().requested_fixed_buffer_frames,
        Some(config.buffer_frames)
    );
    assert_eq!(
        driver.telemetry().health.last_buffer_frames.load(Relaxed),
        config.buffer_frames
    );
    assert!(!driver.pipewire_capture().unwrap().available());
    drop(driver);
    println!(
        "App driver: routed stereo playback, actual stereo capture and monitoring, graph swap, interrupted take on input loss and fixed-quantum playback-only restart"
    );

    let (_reject, rejected_socket) =
        private_daemon("app-reject", "", "default.clock.quantum = 256");
    for (remote, error) in [
        (remote.with_file_name("missing"), "remote connection failed"),
        (rejected_socket, "filter rejected"),
    ] {
        config.pipewire.remote = Some(remote);
        let mut driver = boot_driver(tone_graph(), &config, &loop_);
        assert_eq!(driver.info().backend, "PulseAudio");
        assert!(
            driver.fallback_reason().unwrap().contains(error),
            "{:?}",
            driver.fallback_reason()
        );
        assert!(driver.pipewire_capture().is_none());
        driver.controller().immediate(EngineCommand::Play).unwrap();

        // Observe the intact graph at the private fallback sink's monitor.
        let mut recorder = Command::new("parec")
            .args([
                "--raw",
                "--format=float32le",
                "--rate=48000",
                "--channels=2",
                "--device=rusty_private.monitor",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut pipe = recorder.stdout.take().unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut pcm = [0; 4096];
            while pipe.read_exact(&mut pcm).is_ok() {
                if pcm
                    .chunks_exact(4)
                    .any(|s| f32::from_le_bytes(s.try_into().unwrap()).abs() > 1e-5)
                {
                    let _ = send.send(());
                    break;
                }
            }
        });
        let result = receive.recv_timeout(Duration::from_secs(3));
        let _ = recorder.kill();
        recorder.wait().unwrap();
        reader.join().unwrap();
        result.expect("no PCM from fallback graph at the private Pulse monitor");
        assert!(driver.startup_to_first_callback().is_some());
        println!("App driver: {error} fell back to audible-range PCM at the private Pulse monitor");
    }
}
