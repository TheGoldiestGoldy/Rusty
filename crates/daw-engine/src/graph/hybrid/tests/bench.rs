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

/// Callbacks after Play that are reported on their own.
const START: usize = 40;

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
    /// priority), `ahead` (this experiment), `held` (its workers only poll) or
    /// `both` (`rt` and `ahead`). `virtual_device` tells by itself.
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
    /// Seek this often during playback, in callbacks; 0 for never.
    jump: usize,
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
            jump: setting("JUMP", 0),
            busy: setting("BUSY", 0),
            realtime: setting("REALTIME", 0) == 1,
        }
    }

    /// Every track has audio of its own, as in a song: one shared buffer would
    /// stay in the processor's cache and make clips look cheaper than they are.
    /// The clips outlast the run.
    fn graph(&self) -> AudioGraph {
        let end = START * self.frames + (self.seconds + 2) * RATE as usize;
        let mut builder = GraphBuilder::new(RATE);
        for id in 1..=self.tracks {
            let audio = noise(id, end * 11 / 10);
            let (layers, semitones) = match self.scene.as_str() {
                "loops" | "inserts" => (1, 0.0),
                "layers" => (16, 0.0),
                "pitched" => (1, 1.0),
                "stacked" => (16, 1.0),
                other => panic!("no scene {other}"),
            };
            let layer = |layer: u64| {
                let mut clip = clip(&audio, layer * 5, end as u64);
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

/// This process's threads whose name starts with `prefix`.
fn threads(prefix: &str) -> Vec<String> {
    let tasks = fs::read_dir("/proc/self/task").unwrap().flatten();
    let tasks = tasks.map(|task| format!("self/task/{}", task.file_name().display()));
    tasks
        .filter(|task| {
            fs::read_to_string(format!("/proc/{task}/comm"))
                .is_ok_and(|name| name.starts_with(prefix))
        })
        .collect()
}

/// Processor time of all helper threads of the engine.
fn helpers_used() -> u64 {
    let helpers = ["rusty-ahead", "rusty-ren"].map(threads).concat();
    helpers.iter().map(|task| used(task)).sum()
}

fn resident_kib() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|line| line.strip_prefix("VmRSS:"));
    let size = line.unwrap().split_whitespace().next();
    size.unwrap().parse().unwrap()
}

/// (hits, misses) of this process so far.
fn all_reads() -> [u64; 2] {
    [0, 1].map(|index| ALL_READS[index].load(Ordering::Relaxed))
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

/// Callbacks that are due one period apart.
struct Clock {
    due: Instant,
    period: Duration,
}

impl Clock {
    /// Half a period before the next callback: a command comes at any moment.
    fn wait_halfway(&self) {
        let halfway = self.due.checked_sub(self.period / 2).unwrap();
        thread::sleep(halfway.saturating_duration_since(Instant::now()));
    }

    /// Run `callback` when it is due: how late it started, how long it took,
    /// and whether it ended after the next one was due.
    fn run(&mut self, callback: impl FnOnce()) -> (Duration, Duration, bool) {
        thread::sleep(self.due.saturating_duration_since(Instant::now()));
        let entered = Instant::now();
        callback();
        let left = Instant::now();
        let woke_late = entered.saturating_duration_since(self.due);
        self.due += self.period;
        (woke_late, left - entered, left > self.due)
    }
}

/// The driver decides how to render, as in the app: `RUSTY_EXPERIMENT_HYBRID`
/// turns this experiment on, `RUSTIE_RENDER_THREADS=0` the real-time pool off.
#[test]
#[ignore = "requires a private sound server with a null sink and no other device"]
fn virtual_device() {
    // Never the user's own server or sound card.
    let server = std::env::var("PULSE_SERVER").unwrap();
    assert!(server.contains("rusty-private"), "{server}");
    assert!(fs::read_dir("/dev/snd").unwrap().next().is_none());
    let setup = Setup::read();
    let graph = setup.graph();
    let _busy = Busy::start(setup.busy);
    let config = DriverConfig {
        backend_preference: Backend::PulseAudio,
        sample_rate: RATE,
        buffer_frames: setup.frames as u32,
        ..DriverConfig::default()
    };
    let mut driver = AudioDriver::start(graph, &config).unwrap();
    let info = driver.info().clone();
    assert_eq!(info.backend, "PulseAudio");
    let read_ahead_threads = threads("rusty-ahead").len();
    let mode = match (read_ahead_threads, info.render_workers) {
        (0, 0) => "serial",
        (0, _) => "rt",
        (_, 0) => "ahead",
        _ => unreachable!("the driver starts one kind of helper"),
    };
    let telemetry = Arc::clone(driver.controller().telemetry());
    driver.controller().seek_arrangement(0, 1).unwrap();
    driver.controller().immediate(EngineCommand::Play).unwrap();
    // Leave out the start of the stream, where the server fills its buffer.
    thread::sleep(Duration::from_secs(1));
    let health = &telemetry.health;
    health.reset_xruns();
    health.callback_frames_max.store(0, Ordering::Relaxed);
    let started = telemetry.callbacks.load(Ordering::Relaxed);
    let [hits, misses] = all_reads();
    let helper_ns = helpers_used();
    thread::sleep(Duration::from_secs(setup.seconds as u64));
    let helper_ns = helpers_used() - helper_ns;
    let after = all_reads();
    println!(
        "BENCH {}",
        serde_json::json!({
            "mode": mode, "device": info.device, "priority": info.rt_scheduling.to_string(),
            "helpers": read_ahead_threads + info.render_workers, "scene": setup.scene,
            "tracks": setup.tracks, "frames": setup.frames, "busy": setup.busy,
            "seconds": setup.seconds,
            "callbacks": telemetry.callbacks.load(Ordering::Relaxed) - started,
            "callback_frames": health.callback_frames_max.load(Ordering::Relaxed),
            "backend_xruns": health.backend_xruns.load(Ordering::Relaxed),
            "timing_gaps": health.timing_gaps.load(Ordering::Relaxed),
            "stream_errors": health.stream_errors.load(Ordering::Relaxed),
            "panicked": health.panicked.load(Ordering::Relaxed),
            "peak": f32::from_bits(telemetry.output_peak_bits.load(Ordering::Relaxed)),
            "hits": after[0] - hits, "misses": after[1] - misses,
            "helper_cpu": helper_ns as f64 / 1e7 / setup.seconds as f64,
        })
    );
}

#[test]
#[ignore = "benchmark: one mode per process, see the module notes"]
fn paced() {
    let setup = Setup::read();
    let graph = setup.graph();
    let before = resident_kib();
    // Before the callback gets its priority: threads inherit it.
    let _busy = Busy::start(setup.busy);
    let workers = match setup.mode.as_str() {
        "ahead" | "held" | "both" => PlaybackWorkers::start(setup.threads, setup.pages),
        _ => None,
    };
    let controls = workers.as_ref().map_or_else(Vec::new, controls_of);
    let pool = match setup.mode.as_str() {
        "rt" | "both" => Some(RenderPool::start(setup.threads, true).expect("no real-time worker")),
        "barrier" => RenderPool::start_offline(setup.threads),
        "serial" | "ahead" | "held" => None,
        other => panic!("no mode {other}"),
    };
    let helpers = controls.len() + pool.as_ref().map_or(0, RenderPool::workers);
    let (mut control, mut engine) = create_playback_engine(graph, workers);
    engine.set_render_pool(pool);
    let lanes = pages_of(engine.graph()).len();
    if setup.mode == "held" {
        for control in &controls {
            control.hold.store(true, Ordering::Release);
            eventually("a worker never stopped", || {
                control.held.load(Ordering::Acquire)
            });
        }
    }
    let callback = realtime::current_kernel_tid();
    if setup.realtime {
        let status = realtime::request_realtime_without_inheritance(callback, 10);
        assert!(status.is_realtime(), "callback: {status}");
    }

    // The stream runs, and for a while nobody touches the song.
    let period = Duration::from_secs_f64(setup.frames as f64 / f64::from(RATE));
    let mut clock = Clock {
        due: Instant::now(),
        period,
    };
    let mut out = vec![0.0_f32; setup.frames * 2];
    for _ in 0..RATE as usize / 2 / setup.frames {
        clock.run(|| engine.process_interleaved(&mut out, 2));
    }
    clock.wait_halfway();
    control.seek_arrangement(0, 1).unwrap();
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
    let mut took = Vec::with_capacity(blocks);
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    // Callbacks that were late, and that read some lane themselves: just after
    // Play, and from then on.
    let (mut late, mut missed) = ([0; 2], [0; 2]);
    let (mut over, mut silent, mut jumps) = (0, 0, 0);
    let (mut first, mut woke_late) = (Duration::ZERO, Duration::ZERO);
    let (mut callback_ns, mut helper_ns, mut started) = (0, 0, clock.due);
    let mut reads = all_reads();
    let mut steady = reads;
    for block in 0..START + blocks {
        if block == START {
            (callback_ns, helper_ns) = (used("thread-self"), helpers_used());
            steady = reads;
            // Reading those took a moment, which is not the engine's fault.
            started = Instant::now();
            clock.due = started + period;
        }
        if block > START && setup.jump != 0 && (block - START).is_multiple_of(setup.jump) {
            jumps += 1;
            clock.wait_halfway();
            let target = jumps * 7_919 * 128 % (setup.seconds as u64 * u64::from(RATE));
            control.seek_arrangement(target, 1 + jumps).unwrap();
        }
        let (woke, ran, was_late) = clock.run(|| engine.process_interleaved(&mut out, 2));
        for sample in &out {
            hash = (hash ^ u64::from(sample.to_bits())).wrapping_mul(0x100_0000_01b3);
        }
        let phase = usize::from(block >= START);
        let now = all_reads();
        missed[phase] += usize::from(now[1] > reads[1]);
        reads = now;
        late[phase] += usize::from(was_late);
        if block == 0 {
            first = ran;
        }
        if phase == 1 {
            took.push(ran);
            woke_late = woke_late.max(woke);
            over += usize::from(ran > period);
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

    assert!(setup.mode != "held" || reads[0] == 0);
    took.sort_unstable();
    // Share of the time one callback may take.
    let share = |took: Duration| 100.0 * took.as_secs_f64() / period.as_secs_f64();
    let load = |per_mille: usize| share(took[(took.len() * per_mille).div_ceil(1000) - 1]);
    println!(
        "BENCH {}",
        serde_json::json!({
            "mode": setup.mode, "helpers": helpers, "scene": setup.scene, "tracks": setup.tracks,
            "frames": setup.frames, "pages": setup.pages, "lap": setup.lap, "busy": setup.busy,
            "realtime_callback": setup.realtime, "lanes_ahead": lanes,
            "first": share(first), "start_late": late[0], "start_missed_blocks": missed[0],
            "blocks": blocks, "p50": load(500), "p99": load(990), "p999": load(999),
            "max": load(1000), "late": late[1], "over": over, "silent": silent,
            "woke_late_us": woke_late.as_secs_f64() * 1e6,
            "jumps": jumps, "missed_blocks": missed[1],
            "hits": reads[0] - steady[0], "misses": reads[1] - steady[1],
            "callback_cpu": callback_cpu, "helper_cpu": helper_cpu, "stopped_cpu": stopped_cpu,
            "rss_before_kib": before, "rss_after_kib": after,
            "page_bytes": lanes * setup.pages * size_of::<Mutex<Page>>(),
            "hash": format!("{hash:016x}"),
        })
    );
}
