// SPDX-License-Identifier: GPL-3.0-or-later
//! Paced comparison of the render modes. Callbacks start on a 48 kHz clock, as
//! a sound card would ask for them, but no sound card takes part: a late
//! callback here is a missed deadline on this clock, not a measured dropout.
//!
//! `virtual_device` plays through the real driver and a sound server instead,
//! with a null sink for a device.
//!
//! One run per process, set up by `RUSTY_BENCH_*` variables (see `Setup`).
use super::*;
use crate::driver::{AudioDriver, Backend, DriverConfig};
use crate::parallel::RenderPool;
use std::{fs, hint::black_box, str::FromStr};

fn setting<T: FromStr>(name: &str, default: T) -> T {
    match std::env::var(format!("RUSTY_BENCH_{name}")) {
        Ok(value) => value
            .parse()
            .unwrap_or_else(|_| panic!("bad {name}: {value}")),
        Err(_) => default,
    }
}

struct Setup {
    /// `serial`, `rt` (the real-time pool), `barrier` (that pool at ordinary
    /// priority), `ahead` (this experiment), `held` (its workers never run) or
    /// `both` (`rt` and `ahead`).
    mode: String,
    /// Helper threads, for `both` of each kind.
    threads: usize,
    /// `loops`: one clip per track. `layers`: 16 at once. `pitched`: one,
    /// a semitone up. `stacked`: 16 of those. `inserts`: one plain clip through
    /// EQ8 and COMP.
    scene: String,
    tracks: u32,
    frames: usize,
    seconds: usize,
    pages: usize,
    /// Length of an Arrangement loop in frames; 0 for none.
    lap: u64,
    /// Ordinary-priority threads that never sleep.
    busy: usize,
    /// Give the callback thread real-time priority, as JACK and PipeWire do.
    realtime: bool,
}

impl Setup {
    fn read() -> Self {
        Self {
            mode: setting("MODE", "serial".into()),
            threads: setting("THREADS", 2),
            scene: setting("SCENE", "loops".into()),
            tracks: setting("TRACKS", 64),
            frames: setting("FRAMES", 128),
            seconds: setting("SECONDS", 4),
            pages: setting("PAGES", PAGES),
            lap: setting("LAP", 0),
            busy: setting("BUSY", 0),
            realtime: setting("REALTIME", 0) == 1,
        }
    }

    /// Every track has audio of its own, as in a song: one shared buffer would
    /// stay in the processor's cache and make clips look cheaper than they are.
    fn graph(&self) -> AudioGraph {
        let end = (self.seconds as u64 + 1) * u64::from(RATE);
        let mut builder = GraphBuilder::new(RATE);
        for id in 1..=self.tracks {
            let audio = noise(id, end as usize * 11 / 10);
            let (layers, semitones) = match self.scene.as_str() {
                "loops" | "inserts" => (1, 0.0),
                "layers" => (16, 0.0),
                "pitched" => (1, 1.0),
                "stacked" => (16, 1.0),
                other => panic!("no scene {other}"),
            };
            let layer = |layer: u64| {
                let mut clip = clip(&audio, layer * 5, end);
                clip.source_offset_frames = layer * 997;
                clip.gain = if layer == 0 { 0.7 } else { 0.05 };
                clip.play = ClipPlayback::new(false, 2_f64.powf(semitones / 12.0));
                clip
            };
            let clips = (0..layers).map(layer).collect();
            let mut node = NodeSpec::audio(id, Source::clip_lane(clips));
            if self.scene == "inserts" {
                let inserts = [BuiltinEffectKind::Eq8, BuiltinEffectKind::Compressor];
                node.effects = EffectRack::prepare(&inserts.map(BuiltinEffect::new), RATE);
            }
            builder
                .add_node(node)
                .route(id, MASTER, 1.0 / self.tracks as f32);
        }
        builder.add_node(NodeSpec::master(MASTER));
        builder.build().unwrap()
    }
}

/// Processor time a thread has used, in ns.
fn used(task: &str) -> u64 {
    let line = fs::read_to_string(format!("/proc/{task}/schedstat")).unwrap();
    line.split_whitespace().next().unwrap().parse().unwrap()
}

/// The same for all helper threads of the engine.
fn helpers_used() -> u64 {
    let tasks = fs::read_dir("/proc/self/task").unwrap().flatten();
    let names = tasks.map(|task| format!("self/task/{}", task.file_name().display()));
    names
        .filter(|task| {
            fs::read_to_string(format!("/proc/{task}/comm"))
                .is_ok_and(|name| name.starts_with("rusty-ahead") || name.starts_with("rusty-ren"))
        })
        .map(|task| used(&task))
        .sum()
}

fn resident_kib() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|line| line.strip_prefix("VmRSS:"));
    let size = line.unwrap().split_whitespace().next();
    size.unwrap().parse().unwrap()
}

struct Busy(Arc<AtomicBool>, Vec<thread::JoinHandle<()>>);

impl Busy {
    fn start(threads: usize) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let spin = |seed: usize| {
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                let mut n = seed;
                while !stop.load(Ordering::Relaxed) {
                    for _ in 0..4_096 {
                        n = black_box(n.wrapping_mul(1_664_525).rotate_left(17));
                    }
                }
            })
        };
        let threads = (0..threads).map(spin).collect();
        Self(stop, threads)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
        for thread in self.1.drain(..) {
            thread.join().unwrap();
        }
    }
}

#[test]
#[ignore = "requires a private sound server with a null sink and no other device"]
fn virtual_device() {
    // Never the user's own server or sound card.
    let server = std::env::var("PULSE_SERVER").unwrap();
    assert!(server.contains("rusty-private"), "{server}");
    assert!(fs::read_dir("/dev/snd").unwrap().next().is_none());
    let setup = Setup::read();
    let mut graph = setup.graph();
    let _busy = Busy::start(setup.busy);
    let ahead = setup.mode == "ahead";
    // The driver starts no other workers in the experiment, and this test has
    // its own to count what they do: the driver's find every lane taken.
    assert_eq!(std::env::var_os("RUSTY_EXPERIMENT_HYBRID").is_some(), ahead);
    let workers = ahead.then(|| PlaybackWorkers::start(setup.threads, setup.pages).unwrap());
    let pages = workers.as_ref().map_or_else(Vec::new, |workers| {
        workers.prepare(&mut graph);
        pages_of(&graph)
    });
    let config = DriverConfig {
        backend_preference: Backend::PulseAudio,
        sample_rate: RATE,
        buffer_frames: setup.frames as u32,
        ..DriverConfig::default()
    };
    let mut driver = AudioDriver::start(graph, &config).unwrap();
    let info = driver.info().clone();
    assert_eq!(info.backend, "PulseAudio");
    let telemetry = Arc::clone(driver.controller().telemetry());
    driver.controller().immediate(EngineCommand::Play).unwrap();
    // Leave out the start of the stream, where the server fills its buffer.
    thread::sleep(Duration::from_secs(1));
    telemetry.health.reset_xruns();
    let started = telemetry.callbacks.load(Ordering::Relaxed);
    let before = reads(&pages);
    thread::sleep(Duration::from_secs(setup.seconds as u64));
    let callbacks = telemetry.callbacks.load(Ordering::Relaxed) - started;
    let after = reads(&pages);
    let health = &telemetry.health;
    println!(
        "BENCH {}",
        serde_json::json!({
            "mode": setup.mode, "device": info.device, "priority": info.rt_scheduling.to_string(),
            "pool_workers": info.render_workers, "scene": setup.scene, "tracks": setup.tracks,
            "busy": setup.busy, "seconds": setup.seconds, "callbacks": callbacks,
            "callback_frames": health.callback_frames_max.load(Ordering::Relaxed),
            "backend_xruns": health.backend_xruns.load(Ordering::Relaxed),
            "timing_gaps": health.timing_gaps.load(Ordering::Relaxed),
            "stream_errors": health.stream_errors.load(Ordering::Relaxed),
            "panicked": health.panicked.load(Ordering::Relaxed),
            "peak": f32::from_bits(telemetry.output_peak_bits.load(Ordering::Relaxed)),
            "hits": after.0 - before.0, "misses": after.1 - before.1,
        })
    );
}

#[test]
#[ignore = "benchmark: one mode per process, see the module notes"]
fn paced() {
    const WARMUP: usize = 40;
    let setup = Setup::read();
    let mut graph = setup.graph();
    let before = resident_kib();
    // Before the callback gets its priority: threads inherit it.
    let _busy = Busy::start(setup.busy);
    let workers = match setup.mode.as_str() {
        "ahead" | "held" | "both" => PlaybackWorkers::start(setup.threads, setup.pages),
        _ => None,
    };
    let mut pages = Vec::new();
    if let Some(workers) = &workers {
        assert_eq!(workers.workers.len(), setup.threads);
        workers.prepare(&mut graph);
        pages = pages_of(&graph);
        for worker in &workers.workers {
            let held = setup.mode == "held";
            worker.control.hold.store(held, Ordering::Release);
            eventually("a worker never stopped", || {
                !held || worker.control.held.load(Ordering::Acquire)
            });
        }
    }
    let pool = match setup.mode.as_str() {
        "rt" | "both" => Some(RenderPool::start(setup.threads, true).expect("no real-time worker")),
        "barrier" => RenderPool::start_offline(setup.threads),
        "serial" | "ahead" | "held" => None,
        other => panic!("no mode {other}"),
    };
    let helpers = pool.as_ref().map_or(0, RenderPool::workers)
        + workers.as_ref().map_or(0, |workers| workers.workers.len());
    let (mut control, mut engine) = create_playback_engine(graph, workers);
    engine.set_render_pool(pool);
    let callback = realtime::current_kernel_tid();
    if setup.realtime {
        let status = realtime::request_realtime_without_inheritance(callback, 10);
        assert!(status.is_realtime(), "callback: {status}");
    }
    if setup.lap != 0 {
        let lap = EngineCommand::SetArrangementLoop {
            start: 0,
            end: setup.lap,
            enabled: true,
        };
        control.immediate(lap).unwrap();
    }
    control.immediate(EngineCommand::Play).unwrap();

    let blocks = setup.seconds * RATE as usize / setup.frames;
    let period = Duration::from_secs_f64(setup.frames as f64 / f64::from(RATE));
    let mut out = vec![0.0_f32; setup.frames * 2];
    let mut took = Vec::with_capacity(blocks);
    let (mut late, mut over, mut silent, mut first) = (0, 0, 0, Duration::ZERO);
    let (mut callback_ns, mut helper_ns) = (0, 0);
    let (mut warmup_misses, mut warmup_late, mut woke_late) = (0, 0, Duration::ZERO);
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut due = Instant::now();
    let mut started = due;
    for block in 0..WARMUP + blocks {
        if block == WARMUP {
            (callback_ns, helper_ns) = (used("thread-self"), helpers_used());
            warmup_misses = reads(&pages).1;
            started = Instant::now();
        }
        thread::sleep(due.saturating_duration_since(Instant::now()));
        let entered = Instant::now();
        engine.process_interleaved(&mut out, 2);
        let left = Instant::now();
        due += period;
        for sample in &out {
            hash = (hash ^ u64::from(sample.to_bits())).wrapping_mul(0x100_0000_01b3);
        }
        if block == 0 {
            first = left - entered;
        }
        if block < WARMUP {
            warmup_late += usize::from(left > due);
        } else {
            took.push(left - entered);
            woke_late = woke_late.max(entered.saturating_duration_since(due - period));
            late += usize::from(left > due);
            over += usize::from(left - entered > period);
            silent += usize::from(out.iter().all(|sample| *sample == 0.0));
        }
    }
    let wall = started.elapsed().as_nanos() as f64;
    let percent = |ns: u64| 100.0 * ns as f64 / wall;
    let callback_cpu = percent(used("thread-self") - callback_ns);
    let helper_cpu = percent(helpers_used() - helper_ns);
    let after = resident_kib();

    // What the helpers cost while the song is stopped.
    control.immediate(EngineCommand::Stop).unwrap();
    engine.process_interleaved(&mut out, 2);
    thread::sleep(Duration::from_millis(500));
    let stopped = (helpers_used(), Instant::now());
    thread::sleep(Duration::from_secs(1));
    let stopped_cpu = 100.0 * (helpers_used() - stopped.0) as f64;
    let stopped_cpu = stopped_cpu / stopped.1.elapsed().as_nanos() as f64;

    let (hits, misses) = reads(&pages);
    let misses = misses - warmup_misses;
    assert!(setup.mode != "held" || hits == 0);
    took.sort_unstable();
    // Share of the time one callback may take.
    let load = |per_mille: usize| {
        let took = took[(took.len() * per_mille).div_ceil(1000) - 1];
        100.0 * took.as_secs_f64() / period.as_secs_f64()
    };
    println!(
        "BENCH {}",
        serde_json::json!({
            "mode": setup.mode, "helpers": helpers, "scene": setup.scene, "tracks": setup.tracks,
            "frames": setup.frames, "pages": setup.pages, "lap": setup.lap, "busy": setup.busy,
            "realtime_callback": setup.realtime, "blocks": blocks, "lanes_ahead": pages.len(),
            "p50": load(500), "p99": load(990), "p999": load(999), "max": load(1000),
            "first": 100.0 * first.as_secs_f64() / period.as_secs_f64(),
            "woke_late_us": woke_late.as_secs_f64() * 1e6,
            "warmup_late": warmup_late, "late": late, "over": over, "silent": silent,
            "hits": hits, "warmup_misses": warmup_misses, "misses": misses,
            "callback_cpu": callback_cpu, "helper_cpu": helper_cpu, "stopped_cpu": stopped_cpu,
            "rss_before_kib": before, "rss_after_kib": after,
            "page_bytes": pages.len() * setup.pages * size_of::<Mutex<Page>>(),
            "hash": format!("{hash:016x}"),
        })
    );
}
