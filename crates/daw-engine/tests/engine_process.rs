// SPDX-License-Identifier: GPL-3.0-or-later
//! The audio engine in its own process (see `daw_engine::process`).
//!
//! Songs play twice with the same actions between the same blocks: once in this
//! process and once in the engine process, through a stand-in for a sound card.
//! The output has to be the same, bit for bit. Then the engine process is
//! killed, crashed, hung and overloaded.
//!
//! The engine process has to be forked before this program starts a thread, so
//! this is not an ordinary test harness. Every test runs in its own copy of the
//! program. The arguments and the output look like the usual ones.

#[path = "support/stress_scenes.rs"]
mod scenes;

use std::{
    alloc::System,
    process::{Command, ExitCode, Stdio},
    ptr::NonNull,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use daw_engine::{
    ArrangementSchedule, ArrangementSequencer, AudioGraph, AutomationCurve, AutomationParam,
    Controller, EngineCommand, GraphBuilder, NativeKind, NativeParamHandle, NativeParamStore,
    NodeSpec, RenderEngine, Source, StereoFrame, TimedLiveMidi, build_native_instrument,
    create_engine,
    live_plugin::{LiveMidiMessage, live_plugin_pair},
    parallel::RenderPool,
    process::{self, EngineProcess, Failure, Kept, Opened, Request, SharedAllocator, shared},
    realtime,
    session::{SessionLaunch, TrackLaunch},
    track_capture::TrackCapture,
};
use scenes::{BLOCK, RATE};

#[global_allocator]
static ALLOCATOR: SharedAllocator = SharedAllocator(System);

const TESTS: &[(&str, fn())] = &[
    (
        "private_sources_are_rejected_before_start",
        private_sources_are_rejected_before_start,
    ),
    (
        "controller_checks_replacement_sources",
        controller_checks_replacement_sources,
    ),
    ("cpu_time_uses_the_host_clock", cpu_time_uses_the_host_clock),
    #[cfg(feature = "native-pipewire")]
    ("pipewire_checks_both_inputs", pipewire_checks_both_inputs),
    ("edits_during_playback_sound_the_same", edits_sound_the_same),
    ("session_launches_sound_the_same", launches_sound_the_same),
    ("render_workers_sound_the_same", workers_sound_the_same),
    ("a_knob_reaches_the_engine_process", knobs_sound_the_same),
    (
        "stop_gives_a_plugin_its_own_value_back",
        stop_restores_a_value,
    ),
    ("a_take_is_the_same_recording", takes_are_the_same),
    ("every_lost_engine_is_reported", reports_each_loss),
    ("a_lost_helper_is_explained", explains_a_lost_helper),
    (
        "a_killed_engine_leaves_the_app_and_the_song",
        survives_a_kill,
    ),
    ("kills_at_any_moment_are_survived", survives_kills_anywhere),
    ("a_crash_in_the_callback_is_contained", survives_a_crash),
    ("an_engine_that_does_not_answer_is_stopped", stops_a_hang),
    (
        "a_panicking_open_reports_loss_not_refusal",
        panicking_open_is_lost,
    ),
    ("an_engine_that_keeps_crashing_is_given_up", gives_up),
    ("a_refused_stream_gives_its_engine_back", survives_a_refusal),
    ("closing_streams_returns_all_memory", returns_all_memory),
    ("closing_returns_multiple_batches", returns_multiple_batches),
    ("nothing_outlives_the_app", ends_with_the_app),
    ("overload_costs_priority_and_not_the_engine", steps_down),
    (
        "refused_render_workers_join_without_reopening_audio",
        refused_workers,
    ),
    (
        "new_audio_costs_the_callback_no_page_faults",
        maps_pages_first,
    ),
    #[cfg(feature = "test-gates")]
    (
        "a_rehearsal_finds_what_the_engine_process_cannot_use",
        rehearsals_find_mistakes,
    ),
];

/// Run by other tests in a copy of the program.
const HELPERS: &[(&str, fn())] = &[
    ("replace_on_private_alsa", replace_on_private_alsa),
    ("hold_an_engine", hold_an_engine),
    ("never_sleeps", never_sleeps),
    ("measure_cores", measure_cores),
    ("a_refused_thread_is_asked_for_again", asks_again),
    ("restore_worker_priority", restore_worker_priority),
    ("kill_engines", kill_engines),
    ("slow_priority_replies", slow_priority_replies),
];

#[cfg(not(feature = "test-gates"))]
const REHEARSALS: &[(&str, fn())] = &[];

#[cfg(feature = "test-gates")]
const REHEARSALS: &[(&str, fn())] = &[
    ("rehearse_shared_audio", || rehearse_reading(shared(audio))),
    ("rehearse_private_audio", || rehearse_reading(audio())),
    ("rehearse_a_private_meter", rehearse_a_private_meter),
    ("rehearse_a_freed_clip", rehearse_a_freed_clip),
    ("rehearse_into_a_buffer", rehearse_into_a_buffer),
    ("rehearse_a_late_static", rehearse_a_late_static),
    ("rehearse_a_panic", rehearse_a_panic),
    (
        "rehearse_changing_shared_data",
        rehearse_changing_shared_data,
    ),
    ("rehearse_a_song", rehearse_a_song),
    (
        "rehearse_while_the_app_records",
        rehearse_while_the_app_records,
    ),
    ("rehearse_allocating", rehearse_allocating),
    ("rehearse_half_a_hand_over", rehearse_half_a_hand_over),
    (
        "rehearse_dropping_a_private_clip",
        rehearse_dropping_a_private_clip,
    ),
];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [flag, name] = args.as_slice()
        && flag == "--one"
    {
        let (_, test) = TESTS
            .iter()
            .chain(HELPERS)
            .chain(REHEARSALS)
            .find(|(known, _)| known == name)
            .expect("a known test");
        process::prepare().expect("the engine process can be prepared");
        test();
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|arg| arg == "--list") {
        TESTS.iter().for_each(|(name, _)| println!("{name}: test"));
        return ExitCode::SUCCESS;
    }
    let wanted = |name: &str| {
        let mut filters = args.iter().filter(|arg| !arg.starts_with('-')).peekable();
        filters.peek().is_none() || filters.any(|filter| name.contains(filter.as_str()))
    };
    let chosen: Vec<_> = TESTS.iter().filter(|(name, _)| wanted(name)).collect();
    println!("\nrunning {} tests", chosen.len());
    let failed = Mutex::new(Vec::new());
    let waiting = Mutex::new(chosen.iter());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let next = waiting.lock().unwrap().next();
                    let Some((name, _)) = next else { return };
                    let run = this_program(name).output().expect("run a copy");
                    if run.status.success() {
                        println!("test {name} ... ok");
                    } else {
                        println!("test {name} ... FAILED");
                        let said = String::from_utf8_lossy(&run.stderr).into_owned();
                        failed.lock().unwrap().push((*name, run.status, said));
                    }
                }
            });
        }
    });
    let failed = failed.into_inner().unwrap();
    if !failed.is_empty() {
        println!("\nfailures:");
    }
    for (name, status, said) in &failed {
        println!("\n---- {name} ({status}) ----\n{said}");
    }
    for (name, ..) in &failed {
        println!("    {name}");
    }
    println!(
        "\ntest result: {}. {} passed; {} failed; 0 ignored; 0 measured; {} filtered out\n",
        if failed.is_empty() { "ok" } else { "FAILED" },
        chosen.len() - failed.len(),
        failed.len(),
        TESTS.len() - chosen.len(),
    );
    ExitCode::from(u8::from(!failed.is_empty()) * 101)
}

/// `RUSTY_SHARED_AUDIT` guards the whole app against data that only the app can
/// read. It must find each kind, and nothing else.
#[cfg(feature = "test-gates")]
fn rehearsals_find_mistakes() {
    for (helper, finding) in [
        ("rehearse_shared_audio", None),
        ("rehearse_changing_shared_data", None),
        ("rehearse_a_song", None),
        ("rehearse_while_the_app_records", None),
        ("rehearse_allocating", None),
        ("rehearse_half_a_hand_over", None),
        ("rehearse_into_a_buffer", None),
        (
            "rehearse_private_audio",
            Some("40 bytes into 4000 bytes of the app"),
        ),
        (
            "rehearse_a_private_meter",
            Some("0 bytes into 4 bytes of the app"),
        ),
        ("rehearse_a_freed_clip", Some("cannot use a clip")),
        (
            "rehearse_dropping_a_private_clip",
            Some("0 bytes into 4000 bytes of the app"),
        ),
        ("rehearse_a_late_static", Some("sounds different")),
        (
            "rehearse_a_panic",
            Some("engine process panics with a table"),
        ),
    ] {
        let mut run = this_program(helper);
        let run = run.env("RUSTY_SHARED_AUDIT", "1").output().unwrap();
        let said = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.success(), finding.is_none(), "{helper}: {said}");
        // A copy that crashes says so, also when the rehearsal goes on.
        assert!(
            finding.map_or(!said.contains("panicked"), |text| said.contains(text)),
            "{helper}: {said}"
        );
        // And how it got there.
        if finding.is_some_and(|text| text.contains("bytes into")) {
            assert!(
                said.contains("engine_process::rehearse_"),
                "{helper}: {said}"
            );
        }
    }
}

/// The copies must not change what is really playing: the queues, the graph and
/// everything else that the app and the engine share.
#[cfg(feature = "test-gates")]
fn rehearse_changing_shared_data() {
    let mut song = shared(|| vec![0_u32; 100_000]);
    let place = shared(|| AtomicU32::new(0));
    let place = shared(|| Box::new(place));
    process::rehearse("a song", &[], &mut || {
        song.fill(7);
        u64::from(place.fetch_add(1, Ordering::Relaxed))
    });
    assert!(
        song.iter().all(|&word| word == 0),
        "a copy changed the song"
    );
    assert_eq!(place.load(Ordering::Relaxed), 0, "a copy moved the song on");
}

/// The copies start from one state, whatever other threads change meanwhile,
/// such as a recording that comes in.
#[cfg(feature = "test-gates")]
fn rehearse_while_the_app_records() {
    let place = shared(|| Box::new(AtomicU64::new(0)));
    let ended = AtomicBool::new(false);
    // SAFETY: a new page that the copies share with this test. Zero is a valid
    // `AtomicU64`, and the page stays mapped.
    let moved: &AtomicU64 = unsafe {
        let page = libc::mmap(
            std::ptr::null_mut(),
            4096,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED | libc::MAP_ANONYMOUS,
            -1,
            0,
        );
        assert_ne!(page, libc::MAP_FAILED);
        &*page.cast()
    };
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !ended.load(Ordering::Relaxed) {
                place.fetch_add(1, Ordering::Relaxed);
            }
        });
        for _ in 0..5 {
            process::rehearse("a take", &[], &mut || {
                let before = place.load(Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(5));
                if place.load(Ordering::Relaxed) != before {
                    moved.fetch_add(1, Ordering::Relaxed);
                }
                before
            });
        }
        ended.store(true, Ordering::Relaxed);
    });
    assert_eq!(
        moved.load(Ordering::Relaxed),
        0,
        "the take went on in a copy"
    );
}

/// The engine process cannot give back a block of the app.
#[cfg(feature = "test-gates")]
fn rehearse_dropping_a_private_clip() {
    let mut clip = Some(vec![1.0_f32; 1000]);
    process::rehearse("a clip", &[], &mut || {
        drop(clip.take());
        0
    });
}

/// Memory that the engine process allocates for itself is its own.
#[cfg(feature = "test-gates")]
fn rehearse_allocating() {
    // Give this thread free blocks between blocks that stay.
    let kept: Vec<Vec<Box<[u8; 48]>>> = (0..64)
        .map(|_| {
            drop((0..8).map(|_| Box::new([1; 48])).collect::<Vec<_>>());
            (0..8).map(|_| Box::new([1; 48])).collect()
        })
        .collect();
    process::rehearse("a list", &[], &mut || {
        let mut list: Vec<u64> = Vec::new();
        (0..1000).for_each(|value| list.push(value));
        list.iter().sum()
    });
    drop(kept);
}

/// A graph that arrives while the memory is copied can be in a copy by half.
/// Such a copy must not play: it would crash, or compute for ever.
#[cfg(feature = "test-gates")]
fn rehearse_half_a_hand_over() {
    assert!(!process::rehearse("a clip", &[], &mut || process::torn()));
    let assets = shared(scenes::Assets::new);
    // Copying this much takes a while.
    let ballast = shared(|| vec![1_u8; 64 << 20]);
    for wait in 0..20 {
        let (mut controller, mut engine) = create_engine(shared(|| beat(&assets)));
        let next = shared(|| beat(&assets));
        for command in scenes::start_commands() {
            controller.immediate(command).unwrap();
        }
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(2 * wait));
                assert!(controller.replace_graph(next).is_ok());
            });
            engine.process_interleaved_at(&mut [0.0; BLOCK * 2], 2, 0);
        });
    }
    drop(ballast);
}

/// Playing with rehearsals gives the same sound as playing without.
#[cfg(feature = "test-gates")]
fn rehearse_a_song() {
    let play = |rehearsed: bool| {
        let assets = if rehearsed {
            shared(scenes::Assets::new)
        } else {
            scenes::Assets::new()
        };
        let build = || beat(&assets);
        let graph = if rehearsed { shared(build) } else { build() };
        assert_eq!(graph.is_shared(), rehearsed);
        let mut player = Player::here(graph);
        player.start();
        player.blocks(200);
        std::mem::take(&mut player.output)
    };
    assert!(play(true) == play(false), "rehearsals changed the sound");
}

#[cfg(feature = "test-gates")]
fn audio() -> Vec<f32> {
    (0..1000).map(|index| index as f32).collect()
}

#[cfg(feature = "test-gates")]
fn rehearse_reading(audio: Vec<f32>) {
    process::rehearse("a clip", &[], &mut || {
        audio[10..]
            .iter()
            .map(|sample| u64::from(sample.to_bits()))
            .sum()
    });
}

#[cfg(feature = "test-gates")]
fn rehearse_a_private_meter() {
    let meter = Box::new(AtomicU32::new(0));
    process::rehearse("a meter", &[], &mut || {
        meter.store(1, Ordering::Relaxed);
        0
    });
}

/// A buffer that the test hands over stays usable, also one that the check does
/// not know as a block of the app.
#[cfg(feature = "test-gates")]
fn rehearse_into_a_buffer() {
    use std::alloc::GlobalAlloc;
    let layout = std::alloc::Layout::array::<f32>(4_096).unwrap();
    // SAFETY: the size is not zero, and all bytes zero is a valid `f32`.
    // Another block of the app lies next to it.
    let buffer = unsafe {
        let start = GlobalAlloc::alloc_zeroed(&System, layout).cast::<f32>();
        assert!(!start.is_null());
        std::slice::from_raw_parts_mut(start, 4_096)
    };
    let neighbour = vec![1.0_f32; 64];
    let own = process::place(&*buffer);
    process::rehearse("a buffer", &[own], &mut || {
        buffer.fill(1.0);
        0
    });
    drop(neighbour);
    // SAFETY: allocated above with this layout, and not used after this.
    unsafe { GlobalAlloc::dealloc(&System, buffer.as_mut_ptr().cast(), layout) };
}

/// The app's memory is out of reach also where the app no longer uses it.
#[cfg(feature = "test-gates")]
fn rehearse_a_freed_clip() {
    // Below what the system would take back, and with free pages of its own.
    let clip = vec![1.0_f32; 16_000];
    let freed = clip.as_ptr() as usize + 32_000;
    drop(clip);
    process::rehearse("a clip", &[], &mut || {
        // SAFETY: a wrong read on purpose. The heap keeps these pages mapped,
        // and only copies of the program get here.
        unsafe { (freed as *const u64).read_volatile() }
    });
}

/// Rust's own report of a panic asks for the thread's name, which belongs to
/// the app.
#[cfg(feature = "test-gates")]
fn rehearse_a_panic() {
    static READY: AtomicU32 = AtomicU32::new(0);
    READY.store(1, Ordering::Relaxed);
    let test = std::thread::Builder::new().name("tests::panic".into());
    let test = test.spawn(|| {
        process::rehearse("a table", &[], &mut || {
            assert_eq!(READY.load(Ordering::Relaxed), 1, "not ready");
            0
        });
    });
    assert!(test.unwrap().join().is_ok());
}

#[cfg(feature = "test-gates")]
fn rehearse_a_late_static() {
    static TABLE: AtomicU64 = AtomicU64::new(0);
    TABLE.store(7, Ordering::Relaxed);
    process::rehearse("a table", &[], &mut || TABLE.load(Ordering::Relaxed));
}

fn this_program(test: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--one", test]);
    command
}

/// A stand-in for a sound card. The callback renders one block each time the
/// app asks for one.
struct Card {
    engine: RenderEngine,
    workers: usize,
    /// Blocks asked for, and rendered.
    asked: AtomicU64,
    rendered: AtomicU64,
    closed: AtomicBool,
    crash: AtomicBool,
    now_ns: AtomicU64,
    /// Page faults of the callback thread during the last block.
    faults: AtomicU64,
    out: [AtomicU32; BLOCK * 2],
}

struct Playing {
    card: NonNull<Card>,
    callback: Option<std::thread::JoinHandle<()>>,
}

// SAFETY: the callback thread is the only one that uses the engine, and it is
// joined before the card goes back to the app. The rest are atomics.
unsafe impl Send for Playing {}

impl Kept for Playing {
    fn ask(&mut self) -> u32 {
        BLOCK as u32
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        // SAFETY: the app keeps the card until this stream is closed.
        let card = unsafe { self.card.as_ref() };
        card.closed.store(true, Ordering::Release);
        let _ = self.callback.take().unwrap().join();
        // SAFETY: the callback thread has ended.
        unsafe { self.card.as_mut() }.engine.set_render_pool(None);
    }
}

fn thread_faults() -> u64 {
    // SAFETY: fills a valid struct about this thread.
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_THREAD, &mut usage);
        usage.ru_minflt as u64
    }
}

/// Runs in the engine process.
fn play_card(request: Request<'_>) -> Result<Opened, String> {
    struct Lent(NonNull<Card>);
    // SAFETY: as for `Playing`.
    unsafe impl Send for Lent {}
    impl Lent {
        /// Takes all of `self`, so that a closure moves the whole.
        fn card(self) -> NonNull<Card> {
            self.0
        }
    }
    let card = NonNull::new(request.shared.cast::<Card>()).ok_or("no card")?;
    // SAFETY: the app lends a valid card and leaves the engine alone.
    let engine = unsafe { &mut (*card.as_ptr()).engine };
    // SAFETY: as above.
    engine.set_render_pool(RenderPool::start(
        unsafe { (*card.as_ptr()).workers },
        false,
    ));
    let lent = Lent(card);
    let callback = std::thread::spawn(move || {
        let card = lent.card();
        // SAFETY: atomics only, apart from the engine, which this thread owns.
        let (engine, card) = unsafe { (&mut (*card.as_ptr()).engine, card.as_ref()) };
        let mut out = [0.0_f32; BLOCK * 2];
        let mut block = 0;
        loop {
            while card.asked.load(Ordering::Acquire) == block {
                if card.closed.load(Ordering::Acquire) {
                    return;
                }
                std::thread::yield_now();
            }
            if card.crash.load(Ordering::Relaxed) {
                // SAFETY: not safe at all. This is the crash under test.
                unsafe { std::ptr::without_provenance_mut::<u8>(8).write_volatile(1) };
            }
            let before = thread_faults();
            engine.process_interleaved_at(&mut out, 2, card.now_ns.load(Ordering::Relaxed));
            card.faults
                .store(thread_faults() - before, Ordering::Relaxed);
            for (slot, sample) in card.out.iter().zip(out) {
                slot.store(sample.to_bits(), Ordering::Relaxed);
            }
            block += 1;
            card.rendered.store(block, Ordering::Release);
        }
    });
    Ok(Opened {
        keep: Box::new(Playing {
            card,
            callback: Some(callback),
        }),
        reply: b"playing".to_vec(),
    })
}

/// Something that plays a song one block at a time.
struct Player {
    controller: Controller,
    how: How,
    frame: u64,
    output: Vec<f32>,
}

enum How {
    Here(Box<RenderEngine>),
    EngineProcess {
        process: Arc<EngineProcess>,
        stream: Option<process::Stream>,
        card: NonNull<Card>,
    },
}

impl Player {
    fn here(graph: AudioGraph) -> Self {
        let (controller, engine) = create_engine(graph);
        Self::new(controller, How::Here(Box::new(engine)))
    }

    fn engine_process(graph: AudioGraph, workers: usize) -> Self {
        let process = process::engine().unwrap().expect("an engine process");
        Self::open(process, graph, workers).expect("the engine process opens it")
    }

    /// `None` when `process` ended meanwhile. The card then stays as it is.
    fn open(process: Arc<EngineProcess>, graph: AudioGraph, workers: usize) -> Option<Self> {
        let (controller, card) = shared(|| {
            let (controller, engine) = create_engine(graph);
            let card = Box::new(Card {
                engine,
                workers,
                asked: AtomicU64::new(0),
                rendered: AtomicU64::new(0),
                closed: AtomicBool::new(false),
                crash: AtomicBool::new(false),
                now_ns: AtomicU64::new(0),
                faults: AtomicU64::new(0),
                out: [const { AtomicU32::new(0) }; BLOCK * 2],
            });
            (controller, NonNull::new(Box::into_raw(card)).unwrap())
        });
        // SAFETY: `play_card` takes a card in shared memory, and `drop` below
        // only frees it once the stream is closed.
        let opened = unsafe {
            process.open(
                play_card,
                b"",
                card.as_ptr().cast(),
                Duration::from_secs(10),
            )
        };
        let (stream, reply) = match opened {
            Err(Failure::Lost) => return None,
            opened => opened.expect("the stream opens"),
        };
        assert_eq!(reply, b"playing");
        assert_eq!(stream.ask()?, BLOCK as u32);
        let how = How::EngineProcess {
            process,
            stream: Some(stream),
            card,
        };
        Some(Self::new(controller, how))
    }

    fn new(controller: Controller, how: How) -> Self {
        Self {
            controller,
            how,
            frame: 0,
            output: Vec::new(),
        }
    }

    fn card(&self) -> &Card {
        match &self.how {
            // SAFETY: the app side only reads the atomics.
            How::EngineProcess { card, .. } => unsafe { card.as_ref() },
            How::Here(_) => unreachable!("plays without a card"),
        }
    }

    fn start(&mut self) {
        for command in scenes::start_commands() {
            self.controller.immediate(command).unwrap();
        }
    }

    /// Render one block. `false` when the engine process ended instead.
    fn block(&mut self) -> bool {
        let now_ns = self.frame * 1_000_000_000 / u64::from(RATE);
        self.frame += BLOCK as u64;
        match &mut self.how {
            How::Here(engine) => {
                let mut out = [0.0; BLOCK * 2];
                engine.process_interleaved_at(&mut out, 2, now_ns);
                self.output.extend_from_slice(&out);
            }
            How::EngineProcess { process, card, .. } => {
                // SAFETY: only the atomics are used here.
                let card = unsafe { card.as_ref() };
                card.now_ns.store(now_ns, Ordering::Relaxed);
                let block = card.asked.fetch_add(1, Ordering::Release) + 1;
                let deadline = Instant::now() + Duration::from_secs(20);
                while card.rendered.load(Ordering::Acquire) < block {
                    if process.is_lost() {
                        return false;
                    }
                    assert!(Instant::now() < deadline, "the callback stands still");
                    std::thread::yield_now();
                }
                let out = card.out.iter();
                self.output
                    .extend(out.map(|bits| f32::from_bits(bits.load(Ordering::Relaxed))));
            }
        }
        self.controller.collect_retired();
        true
    }

    fn blocks(&mut self, count: usize) {
        for _ in 0..count {
            assert!(self.block(), "the engine process ended");
        }
    }

    /// Close the stream. `false` when the engine process was lost.
    fn close(&mut self) -> bool {
        let How::EngineProcess { stream, card, .. } = &mut self.how else {
            return true;
        };
        let Some(stream) = stream.take() else {
            return true;
        };
        let closed = stream.close();
        if closed {
            // SAFETY: from `Box::into_raw`, and the stream is closed.
            drop(unsafe { Box::from_raw(card.as_ptr()) });
        }
        closed
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.close();
    }
}

/// Play `song` in this process and in the engine process, with the same
/// `actions` between the same blocks, and compare what comes out.
fn compare(
    workers: usize,
    song: impl Fn() -> AudioGraph,
    actions: impl Fn(&mut Player),
) -> Vec<f32> {
    let mut here = Player::here(shared(&song));
    let mut there = Player::engine_process(shared(&song), workers);
    actions(&mut here);
    actions(&mut there);
    assert_eq!(here.output.len(), there.output.len());
    let peak = here
        .output
        .iter()
        .fold(0.0_f32, |peak, s| peak.max(s.abs()));
    assert!(peak > 0.01, "a silent song proves nothing");
    if let Some(at) = here
        .output
        .iter()
        .zip(&there.output)
        .position(|(a, b)| a.to_bits() != b.to_bits())
    {
        panic!(
            "block {} differs: {} here, {} in the engine process",
            at / (2 * BLOCK),
            here.output[at],
            there.output[at]
        );
    }
    assert!(there.close(), "the engine process still runs");
    std::mem::take(&mut here.output)
}

fn edits_sound_the_same() {
    const TRACKS: u32 = 16;
    let assets = shared(scenes::Assets::new);
    let schedule = shared(|| scenes::beat_schedule(TRACKS, 4));
    let targets = scenes::live_midi_targets(TRACKS);
    compare(
        0,
        || scenes::beat_graph(TRACKS, &assets, &schedule, 1),
        |player| {
            player.start();
            let live = player.controller.live_midi_sender();
            let mut revision = 1;
            for block in 0..1_500_usize {
                if block % 37 == 36 {
                    revision += 1;
                    let graph = shared(|| scenes::beat_graph(TRACKS, &assets, &schedule, revision));
                    assert!(
                        player
                            .controller
                            .replace_graph_live(graph, revision)
                            .is_ok()
                    );
                }
                if block % 93 == 92 {
                    revision += 1;
                    let sequencer =
                        shared(|| ArrangementSequencer::new(&schedule).with_revision(revision));
                    assert!(player.controller.replace_sequencer(sequencer).is_ok());
                }
                if block % 200 == 150 {
                    let frame = (block as u64 * 7_919) % scenes::LOOP_FRAMES;
                    revision += 1;
                    player.controller.seek_arrangement(frame, revision).unwrap();
                }
                if block % 5 == 0 {
                    let node = targets[block / 5 % targets.len()];
                    let pitch = 48 + (block / 5 % 24) as u8;
                    for (message, after) in [
                        (LiveMidiMessage::NoteOn(pitch, 90), 0),
                        (LiveMidiMessage::NoteOff(pitch), 60),
                    ] {
                        live.send(TimedLiveMidi {
                            time_ns: (player.frame + after) * 1_000_000_000 / u64::from(RATE),
                            node,
                            channel: 0,
                            message,
                            generation: 0,
                            delivery_id: 0,
                        });
                    }
                }
                player.blocks(1);
            }
        },
    );
}

fn launches_sound_the_same() {
    const TRACKS: u32 = daw_engine::session::SESSION_TRACKS as u32;
    let assets = shared(scenes::Assets::new);
    compare(
        0,
        || scenes::session_graph(TRACKS, &assets),
        |player| {
            player.start();
            for launches in 0..12_u64 {
                let launch = shared(|| {
                    let mut launch = SessionLaunch::new(daw_core::PPQ / 4);
                    for (track, slot) in launch.tracks.iter_mut().enumerate() {
                        *slot = TrackLaunch::Clip(track as u64 * 2 + (launches + 1) % 2);
                    }
                    launch
                });
                assert!(player.controller.launch_session(launch).is_ok());
                player.blocks(47);
            }
        },
    );
}

fn workers_sound_the_same() {
    const TRACKS: u32 = 48;
    let assets = shared(scenes::Assets::new);
    let schedule = shared(|| scenes::beat_schedule(TRACKS, 8));
    compare(
        3,
        || scenes::beat_graph(TRACKS, &assets, &schedule, 1),
        |player| {
            player.start();
            player.blocks(400);
        },
    );
}

/// One native synth with a held chord.
fn synth_song(knobs: &NativeParamHandle, kind: NativeKind) -> AudioGraph {
    let mut synth = NodeSpec::midi(1);
    synth.set_native_scope(knobs);
    synth.source = Source::SoundFont {
        instrument: build_native_instrument(kind, RATE, Arc::clone(knobs)),
    };
    let mut builder = GraphBuilder::new(RATE);
    builder.add_node(synth).route(1, 9, 1.0);
    builder.add_node(NodeSpec::master(9));
    builder.build().unwrap()
}

fn knobs_sound_the_same() {
    for kind in NativeKind::ALL {
        let preset = kind.presets()[0].values;
        // Each player gets its own knobs, moved at the same blocks.
        let knobs = Mutex::new(Vec::new());
        let output = compare(
            0,
            || {
                let store = NativeParamStore::new(preset);
                let song = synth_song(&store, kind);
                knobs.lock().unwrap().push(store);
                song
            },
            |player| {
                let store = knobs.lock().unwrap().remove(0);
                player.start();
                let request = player.controller.telemetry().request_native_scope(&store);
                for note in [48, 55, 64] {
                    player
                        .controller
                        .immediate(EngineCommand::NoteOn {
                            node: 1,
                            note,
                            velocity: 100,
                        })
                        .unwrap();
                }
                player.blocks(4);
                let mut trace = [0.0; 256];
                let (_, len) = player
                    .controller
                    .telemetry()
                    .read_native_scope(request, &mut trace)
                    .unwrap();
                assert!(
                    trace[..len].iter().any(|sample| sample.abs() > 0.00001),
                    "{kind:?}"
                );
                let mut values = preset.to_vec();
                for step in 0..3 * values.len() {
                    let index = step % values.len();
                    values[index] = (step % 7) as f32 / 6.0;
                    store.set_values(&values);
                    player.blocks(4);
                }
            },
        );
        assert!(output.iter().all(|sample| sample.is_finite()), "{kind:?}");
    }
}

/// Automation moves a knob that the user has set too. On Stop the callback looks
/// up the user's value in a list that the app keeps.
fn stop_restores_a_value() {
    const KNOB: u32 = 5;
    let (graph, mut worker) = shared(|| {
        let (mut effect, worker) = live_plugin_pair();
        effect.set_key(42);
        let mut node = NodeSpec::audio(1, Source::Silence);
        node.effects.add_live(effect);
        let mut graph = GraphBuilder::new(RATE);
        graph.add_node(node).add_node(NodeSpec::master(2));
        graph.route(1, 2, 1.0);
        let mut graph = graph.build().unwrap();
        let curve = AutomationCurve {
            node: 1,
            param: AutomationParam::Plugin {
                insert: 42,
                param: KNOB,
            },
            points: vec![(0, 0.0), (1 << 20, 0.1)],
            segments: vec![daw_core::AutomationSegment::Linear],
        };
        let schedule = ArrangementSchedule::new(Vec::new(), vec![curve]);
        graph.set_sequencer(ArrangementSequencer::new(&schedule).with_revision(1));
        (graph, worker)
    });
    let control = worker.control();
    let mut player = Player::engine_process(graph, 0);
    // The last value that the plug-in got.
    let mut knob = || {
        let blocks = std::iter::from_fn(|| worker.recv());
        let events = blocks.flat_map(|block| block.param_events().to_vec());
        events.last().map(|event| (event.id, event.value))
    };
    player.controller.immediate(EngineCommand::Play).unwrap();
    player.blocks(16);
    assert!(knob().is_some_and(|(id, value)| id == KNOB && value < 0.1));
    assert!(control.set_param(KNOB, 0.8));
    player.blocks(16);
    let automated = knob();
    assert!(
        automated.is_some_and(|(_, value)| value < 0.1),
        "{automated:?}"
    );
    // While a track is monitored, plug-ins go on.
    for command in [EngineCommand::Stop, EngineCommand::SetMonitoring(true)] {
        player.controller.immediate(command).unwrap();
    }
    player.blocks(16);
    assert_eq!(knob(), Some((KNOB, 0.8)));
}

fn takes_are_the_same() {
    const TRACKS: u32 = 16;
    let assets = shared(scenes::Assets::new);
    let schedule = shared(|| scenes::beat_schedule(TRACKS, 0));
    let takes = Mutex::new(Vec::new());
    compare(
        0,
        || scenes::beat_graph(TRACKS, &assets, &schedule, 1),
        |player| {
            let (capture, mut consumer, status) =
                shared(|| TrackCapture::new(scenes::node_id(3), false, RATE as usize * 2));
            player.start();
            player.blocks(20);
            assert!(player.controller.start_track_capture(capture).is_ok());
            let mut take: Vec<StereoFrame> = Vec::new();
            for _ in 0..300 {
                player.blocks(1);
                take.extend(std::iter::from_fn(|| consumer.pop().ok()));
            }
            status.stop();
            player.blocks(2);
            assert!(status.producer_stopped());
            take.extend(std::iter::from_fn(|| consumer.pop().ok()));
            takes.lock().unwrap().push((status.first_frame(), take));
        },
    );
    let takes = takes.into_inner().unwrap();
    assert!(takes[0].1.len() >= 300 * BLOCK);
    assert!(takes[0] == takes[1], "the takes differ");
}

fn beat(assets: &scenes::Assets) -> AudioGraph {
    let schedule = scenes::beat_schedule(16, 0);
    scenes::beat_graph(16, assets, &schedule, 1)
}

/// Play on after `end` ended the engine process in the middle of a song.
fn play_on_after(end: impl FnOnce(&mut Player)) {
    let assets = shared(scenes::Assets::new);
    let mut expected = Player::here(shared(|| beat(&assets)));
    expected.start();
    expected.blocks(200);

    let mut first = Player::engine_process(shared(|| beat(&assets)), 2);
    let told = Arc::new(AtomicBool::new(false));
    if let How::EngineProcess {
        stream: Some(stream),
        ..
    } = &first.how
    {
        let told = Arc::clone(&told);
        stream.on_loss(move || told.store(true, Ordering::Release));
    }
    first.start();
    first.blocks(100);
    end(&mut first);
    // A crash counts once the system has written its crash report.
    let ended = Instant::now();
    while !told.load(Ordering::Acquire) {
        assert!(
            ended.elapsed() < Duration::from_secs(20),
            "nobody said that the engine ended"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    println!("the end was known after {:?}", ended.elapsed());
    assert!(!first.block(), "a lost engine renders nothing");
    // The app can still queue edits and drop its side.
    let _ = first.controller.immediate(EngineCommand::Stop);
    assert!(!first.close(), "closing reports the loss");
    drop(first);

    let mut second = Player::engine_process(shared(|| beat(&assets)), 2);
    second.start();
    second.blocks(200);
    assert!(
        second.output == expected.output,
        "the song sounds as before"
    );
}

/// Kill engines while they open a stream, in the middle of blocks and while new
/// graphs go in. An app gets four engines a minute, so this takes many copies.
fn survives_kills_anywhere() {
    let copies: Vec<(&str, u64)> = ["open", "block", "swap"]
        .into_iter()
        .flat_map(|moment| (0..4).map(move |seed| (moment, seed)))
        .collect();
    for copies in copies.chunks(3) {
        let running = copies.iter().map(|&(moment, seed)| {
            let mut copy = this_program("kill_engines");
            copy.env("RUSTY_TEST_KILL", format!("{moment} {seed}"));
            copy.stdout(Stdio::piped()).stderr(Stdio::piped());
            (moment, copy.spawn().unwrap())
        });
        for (moment, copy) in running.collect::<Vec<_>>() {
            let run = copy.wait_with_output().unwrap();
            let said = String::from_utf8_lossy(&run.stderr);
            assert!(run.status.success(), "{moment}: {said}");
            print!("{}", String::from_utf8_lossy(&run.stdout));
        }
    }
}

fn kill_engines() {
    let wanted = std::env::var("RUSTY_TEST_KILL").expect("a moment and a number");
    let (moment, seed) = wanted.split_once(' ').unwrap();
    let seed: u64 = seed.parse().unwrap();
    let assets = shared(scenes::Assets::new);
    let song = |revision| {
        let schedule = scenes::beat_schedule(16, 0);
        shared(|| scenes::beat_graph(16, &assets, &schedule, revision))
    };
    let mut expected = Player::here(song(1));
    expected.start();
    expected.blocks(200);

    for round in 0..3 {
        let first = song(1);
        let mut next: Vec<_> = (2..32).map(song).collect();
        let process = process::engine().unwrap().unwrap();
        let after = Duration::from_micros((seed * 3 + round) * 700 + 50);
        let pid = process.pid();
        let kill = move || {
            std::thread::sleep(after);
            // SAFETY: signals the engine process this test started.
            assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
            Instant::now()
        };
        let mut killer = (moment == "open").then(|| std::thread::spawn(kill));
        let mut player = Player::open(Arc::clone(&process), first, 2);
        if let Some(player) = &mut player {
            let _ = player.controller.immediate(EngineCommand::Play);
        }
        let killer = killer.take().unwrap_or_else(|| std::thread::spawn(kill));
        while let Some(player) = &mut player
            && player.block()
        {
            if moment == "swap"
                && let Some(graph) = next.pop()
            {
                let revision = 40 - next.len() as u64;
                let _ = player.controller.replace_graph_live(graph, revision);
            }
        }
        let killed = killer.join().unwrap();
        while !process.is_lost() {
            assert!(killed.elapsed() < Duration::from_secs(1), "not noticed");
            std::thread::sleep(Duration::from_micros(100));
        }
        let noticed = killed.elapsed();
        drop(player);
        let started = Instant::now();
        let next = process::engine().unwrap().unwrap();
        assert_ne!(next.pid(), pid);
        assert!(!alive(pid), "two engines use the shared memory");
        let again = started.elapsed();
        assert!(again < Duration::from_secs(2), "{again:?}");
        println!(
            "killed during {moment} after {after:?}: noticed in {noticed:?}, next in {again:?}"
        );
        if round == 2 {
            let mut last = Player::open(next, song(1), 2).expect("the stream opens");
            last.start();
            last.blocks(200);
            assert!(last.output == expected.output, "the song sounds different");
        }
    }
}

fn survives_a_kill() {
    play_on_after(|player| {
        let How::EngineProcess { process, .. } = &player.how else {
            unreachable!()
        };
        // SAFETY: signals the engine process this test started.
        assert_eq!(unsafe { libc::kill(process.pid(), libc::SIGKILL) }, 0);
    });
}

/// The app reports a loss once and then waits for the user. Going on after one
/// loss must not hide the next.
fn reports_each_loss() {
    let end = |engine: &EngineProcess| {
        // SAFETY: signals the engine process this test started.
        assert_eq!(unsafe { libc::kill(engine.pid(), libc::SIGKILL) }, 0);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !engine.is_lost() {
            assert!(Instant::now() < deadline, "the loss was not noticed");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    assert_eq!(process::lost(), None);
    let first = process::engine().unwrap().unwrap();
    assert_eq!(process::lost(), None);
    end(&first);
    assert_eq!(process::lost(), Some(first.pid()));
    assert!(process::waits_for_user());
    assert!(process::engine_for_probe().is_err());
    assert_eq!(process::lost(), Some(first.pid()));
    process::go_on(Some(first.pid()));
    assert_eq!(process::lost(), None);
    assert!(!process::waits_for_user());
    let next = process::engine_for_probe().unwrap().unwrap();
    process::go_on(Some(first.pid()));
    end(&next);
    assert_eq!(process::lost(), Some(next.pid()));
    end(&process::engine().unwrap().unwrap());
    let last = process::engine().unwrap().unwrap();
    assert_eq!(process::lost(), None);
    end(&last);
    process::go_on(Some(last.pid()));
    assert!(process::engine().is_err(), "a fifth start within a minute");
    assert!(
        process::waits_for_user(),
        "after a failed start nothing tries again by itself"
    );
    assert!(
        process::engine_for_probe()
            .err()
            .expect("no automatic restart after failure")
            .contains("press play")
    );
    assert_eq!(process::lost(), None, "the loss is reported once");
    process::go_on(None);
    assert!(!process::waits_for_user());
}

/// Nothing can start another helper. That has to be said at once, and not with
/// advice that never helps.
fn explains_a_lost_helper() {
    fn refused() {
        for _ in 0..6 {
            let started = Instant::now();
            let refused = process::engine().err().expect("no engine without a helper");
            assert!(refused.contains("restart Rusty"), "{refused}");
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(process::waits_for_user());
        }
    }
    if std::env::var_os("RUSTY_TEST_NO_ENGINE_YET").is_none() {
        let early = this_program("a_lost_helper_is_explained")
            .env("RUSTY_TEST_NO_ENGINE_YET", "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&early.stderr);
        assert!(early.status.success(), "{said}");
        let engine = process::engine().unwrap().unwrap();
        let helper = parent_of(engine.pid());
        // SAFETY: signals the helper of this test.
        assert_eq!(unsafe { libc::kill(helper, libc::SIGKILL) }, 0);
        let killed = Instant::now();
        while !engine.is_lost() {
            assert!(killed.elapsed() < Duration::from_secs(1));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!alive(engine.pid()), "the engine outlived its helper");
        return refused();
    }
    let this = std::process::id();
    let children = std::fs::read_to_string(format!("/proc/self/task/{this}/children")).unwrap();
    let helper: i32 = children.trim().parse().expect("one child, the helper");
    // SAFETY: as above.
    assert_eq!(unsafe { libc::kill(helper, libc::SIGKILL) }, 0);
    refused();
}

fn parent_of(pid: i32) -> i32 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let parent = stat.rsplit(") ").next().unwrap().split(' ').nth(1);
    parent.unwrap().parse().unwrap()
}

fn survives_a_crash() {
    play_on_after(|player| {
        player.card().crash.store(true, Ordering::Relaxed);
        player.card().asked.fetch_add(1, Ordering::Release);
    });
}

fn panicking_open_is_lost() {
    fn panic_open(_: Request<'_>) -> Result<Opened, String> {
        panic!("device setup panicked");
    }
    let engine = process::engine().unwrap().unwrap();
    // SAFETY: the handler does not dereference a loan.
    let opened = unsafe {
        engine.open(
            panic_open,
            b"",
            std::ptr::null_mut(),
            Duration::from_secs(2),
        )
    };
    assert_eq!(opened.err(), Some(Failure::Lost));
    let next = process::engine().unwrap().unwrap();
    assert_ne!(next.pid(), engine.pid());
}

fn stops_a_hang() {
    fn hang(_: Request<'_>) -> Result<Opened, String> {
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    let engine = process::engine().unwrap().unwrap();
    let started = Instant::now();
    // SAFETY: `hang` uses nothing.
    let failed =
        unsafe { engine.open(hang, b"", std::ptr::null_mut(), Duration::from_millis(300)) };
    assert_eq!(failed.err(), Some(Failure::Lost));
    assert!(started.elapsed() < Duration::from_secs(2));
    let next = process::engine().unwrap().expect("a new engine process");
    assert_ne!(next.pid(), engine.pid());
    assert!(!alive(engine.pid()), "the old one is gone");
    closing_a_stuck_stream_is_brief(&next);
}

/// The app's window waits while a stream closes.
fn closing_a_stuck_stream_is_brief(engine: &Arc<EngineProcess>) {
    struct Stuck;
    impl Kept for Stuck {}
    impl Drop for Stuck {
        fn drop(&mut self) {
            loop {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
    fn open(_: Request<'_>) -> Result<Opened, String> {
        Ok(Opened {
            keep: Box::new(Stuck),
            reply: Vec::new(),
        })
    }
    // SAFETY: `open` uses nothing.
    let (stream, _) =
        unsafe { engine.open(open, b"", std::ptr::null_mut(), Duration::from_secs(10)) }
            .expect("the engine process opens it");
    let started = Instant::now();
    assert!(!stream.close_within(Duration::from_millis(300)));
    assert!(started.elapsed() < Duration::from_secs(1));
}

fn alive(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .is_ok_and(|stat| !stat.rsplit(") ").next().unwrap_or("").starts_with('Z'))
}

fn gives_up() {
    let mut engines = 0;
    // Never `None`: what ends the engine would end the app too.
    let refused = loop {
        let engine = match process::engine() {
            Ok(engine) => engine.expect("the app does not take over"),
            Err(refused) => break refused,
        };
        engines += 1;
        assert!(engines < 20, "it never gives up");
        // SAFETY: signals the engine process this test started.
        unsafe { libc::kill(engine.pid(), libc::SIGKILL) };
        while !engine.is_lost() {
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    assert!(engines > 1, "one crash is not enough to give up");
    assert!(refused.contains("several times"), "{refused}");
}

fn survives_a_refusal() {
    fn refuse(_: Request<'_>) -> Result<Opened, String> {
        Err("the device is busy".into())
    }
    let engine = process::engine().unwrap().unwrap();
    // SAFETY: `refuse` uses no loan.
    let opened = unsafe { engine.open(refuse, b"", std::ptr::null_mut(), Duration::from_secs(5)) };
    assert_eq!(
        opened.err(),
        Some(Failure::Refused("the device is busy".into()))
    );
    assert_eq!(process::engine().unwrap().unwrap().pid(), engine.pid());
}

fn private_sources_are_rejected_before_start() {
    use daw_engine::{
        ClipPlayback, LaneClip,
        driver::{AudioDriver, DriverConfig, DriverError},
    };
    let frames: Arc<[StereoFrame]> = shared(|| vec![StereoFrame::default(); 32].into());
    let lane = || {
        Source::clip_lane(vec![LaneClip {
            frames: Arc::clone(&frames),
            start_frame: 0,
            end_frame: 32,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            crossfade_frames: 0,
            crossfade_curve: Default::default(),
            play: ClipPlayback::NORMAL,
        }])
    };
    // The node list and PCM are always shared. Only the source varies.
    let graph = |node| {
        shared(|| {
            let mut graph = GraphBuilder::new(RATE);
            graph.add_node(node).add_node(NodeSpec::master(2));
            graph.route(1, 2, 1.0);
            graph.build().unwrap()
        })
    };
    for make in [
        &(|| NodeSpec::audio(1, Source::midi_sine())) as &dyn Fn() -> NodeSpec,
        &|| NodeSpec::rack_midi(1),
        &|| NodeSpec::audio(1, lane()),
    ] {
        assert!(graph(shared(make)).is_shared());
        let private = graph(make());
        assert!(!private.is_shared());
        let config = DriverConfig {
            sample_rate: RATE,
            ..Default::default()
        };
        assert!(
            matches!(AudioDriver::start(private, &config), Err(DriverError::InvalidConfig(reason)) if reason.contains("shared audio memory"))
        );
    }
    // This helper has no other children. Rejecting three bad inputs must
    // not consume the four-start budget, or even fork a single engine.
    let children =
        |pid| std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap();
    let helper: u32 = children(std::process::id()).trim().parse().unwrap();
    assert!(children(helper).is_empty());
}

const NULL_PCM: &str = "pcm.!default { type null }\n";

fn controller_checks_replacement_sources() {
    use std::io::Write;
    let config = std::env::temp_dir().join(format!("rusty-null-{}.conf", std::process::id()));
    std::fs::File::create_new(&config)
        .unwrap()
        .write_all(NULL_PCM.as_bytes())
        .unwrap();
    let result = this_program("replace_on_private_alsa")
        .env("ALSA_CONFIG_PATH", &config)
        .output();
    std::fs::remove_file(config).unwrap();
    let run = result.unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

fn replace_on_private_alsa() {
    use daw_engine::driver::{AudioDriver, DriverConfig};
    let config = std::env::var_os("ALSA_CONFIG_PATH").unwrap();
    assert_eq!(std::fs::read_to_string(config).unwrap(), NULL_PCM);
    let graph = |source| {
        shared(|| {
            let mut graph = GraphBuilder::new(RATE);
            graph
                .add_node(NodeSpec::audio(1, source))
                .add_node(NodeSpec::master(2));
            graph.route(1, 2, 1.0);
            graph.build().unwrap()
        })
    };
    let valid = || graph(shared(Source::midi_sine));
    let private = || graph(Source::midi_sine());
    let config = DriverConfig {
        sample_rate: RATE,
        buffer_frames: 1024,
        promote_realtime: false,
        ..DriverConfig::default()
    };
    let mut driver = AudioDriver::start(valid(), &config).unwrap();
    assert!(driver.in_own_process());
    assert!(driver.replace_graph(private()).is_err());
    assert!(driver.replace_graph_live(private(), 1).is_err());
    assert!(driver.controller().replace_graph(private()).is_err());
    assert!(
        driver
            .controller()
            .replace_graph_live(private(), 2)
            .is_err()
    );
    assert!(driver.controller().replace_graph(valid()).is_ok());
    assert!(driver.controller().replace_graph_live(valid(), 3).is_ok());
    let (mut local, _engine) = create_engine(private());
    assert!(local.replace_graph(private()).is_ok());
    assert!(local.replace_graph_live(private(), 1).is_ok());
}
#[cfg(feature = "native-pipewire")]
fn pipewire_checks_both_inputs() {
    use daw_engine::{driver_pipewire::PipeWireCapture, monitor::RecordingMonitor};
    for (private_capture, private_fallback) in [(true, false), (false, true), (false, false)] {
        let capture = || Arc::new(PipeWireCapture::default());
        let capture = if private_capture {
            capture()
        } else {
            shared(capture)
        };
        let fallback = if private_fallback {
            Arc::new(RecordingMonitor::new())
        } else {
            RecordingMonitor::shared()
        };
        let graph = shared(|| {
            let input = Source::PipeWireInput {
                capture,
                channels: None,
                cursor: 0,
                fallback_cursor: fallback.clocked_cursor(128),
                fallback,
            };
            let mut graph = GraphBuilder::new(RATE);
            graph
                .add_node(NodeSpec::audio(1, input))
                .add_node(NodeSpec::master(2));
            graph.route(1, 2, 1.0);
            graph.build().unwrap()
        });
        assert_eq!(graph.is_shared(), !private_capture && !private_fallback);
    }
}

fn returns_multiple_batches() {
    struct Blocks {
        _buffers: Vec<Vec<u8>>,
    }
    impl Kept for Blocks {}
    fn open(request: Request<'_>) -> Result<Opened, String> {
        // SAFETY: this stream alone borrows the shared vector until CLOSE.
        let buffers = unsafe { &mut *request.shared.cast::<Vec<Vec<u8>>>() };
        Ok(Opened {
            keep: Box::new(Blocks {
                _buffers: std::mem::take(buffers),
            }),
            reply: Vec::new(),
        })
    }
    let engine = process::engine().unwrap().unwrap();
    let before = process::shared_bytes();
    let mut loan = shared(|| {
        Box::new(
            (0..10_000)
                .map(|_| {
                    // Return odd sizes, including blocks resized within their slot.
                    let mut buffer = vec![7_u8; 31];
                    buffer.reserve_exact(2);
                    buffer
                })
                .collect::<Vec<_>>(),
        )
    });
    // SAFETY: the vector and its buffers are shared; do not touch it until
    // the engine confirms it has finished dropping all the buffers.
    let opened = unsafe { engine.open(open, &[], (&raw mut *loan).cast(), Duration::from_secs(5)) };
    assert!(opened.unwrap().0.close());
    assert!(loan.is_empty());
    drop(loan);
    assert_eq!(process::shared_bytes(), before);
}

fn returns_all_memory() {
    let assets = shared(scenes::Assets::new);
    let round = || {
        let mut player = Player::engine_process(shared(|| beat(&assets)), 1);
        player.start();
        player.blocks(20);
        assert!(player.close());
    };
    // Tables are filled on first use.
    round();
    let before = process::shared_bytes();
    for _ in 0..5 {
        round();
    }
    assert_eq!(process::shared_bytes(), before);
}

fn hold_an_engine() {
    println!("{}", process::engine().unwrap().unwrap().pid());
    std::thread::sleep(Duration::from_secs(60));
}

fn ends_with_the_app() {
    use std::io::BufRead as _;
    let mut app = this_program("hold_an_engine")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(app.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let engine: i32 = line.trim().parse().unwrap();
    let helper = parent_of(engine);
    assert!(helper != app.id() as i32 && alive(helper) && alive(engine));
    app.kill().unwrap();
    app.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(helper) || alive(engine) {
        assert!(Instant::now() < deadline, "a process outlived the app");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Runs in the engine process: far longer than the kernel allows a real-time
/// thread to run without a pause.
fn overload(request: Request<'_>) -> Result<Opened, String> {
    struct Nothing;
    impl Kept for Nothing {}
    let busy = Duration::from_millis(u64::from_ne_bytes(request.args.try_into().unwrap()));
    // Streams that were closed long ago have had more threads than there is
    // room for. Asking RealtimeKit this often would only be refused.
    for _ in 0..70 {
        let closed = std::thread::spawn(|| {
            realtime::request_realtime_for_tid(realtime::current_kernel_tid(), 5)
        });
        if closed.join().ok() != Some(realtime::PriorityStatus::GrantedDirect) {
            break;
        }
    }
    let ran = std::thread::spawn(move || {
        let tid = realtime::current_kernel_tid();
        if !realtime::request_realtime_for_tid(tid, 5).is_realtime() {
            return "refused".to_owned();
        }
        let started = Instant::now();
        while started.elapsed() < busy {
            std::hint::spin_loop();
        }
        let during = realtime::query_thread_scheduler(tid).is_realtime();
        // The kernel put its next warning after the kill. The engine process
        // has to take that back, for streams that open meanwhile.
        std::thread::sleep(Duration::from_millis(50));
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: reads a limit into a valid struct.
        unsafe { libc::getrlimit(libc::RLIMIT_RTTIME, &mut limit) };
        let warns = limit.rlim_cur < limit.rlim_max;
        std::thread::sleep(Duration::from_millis(1_500));
        let after = realtime::query_thread_scheduler(tid).is_realtime();
        format!("during {during}, warns {warns}, after {after}")
    });
    let reply = ran.join().map_err(|_| "the thread panicked")?;
    Ok(Opened {
        keep: Box::new(Nothing),
        reply: reply.into_bytes(),
    })
}

fn steps_down() {
    assert_overload(
        Duration::from_millis(800),
        "during false, warns true, after true",
    );
}

/// Don't spend the account's RTKit allowance. Instead, refuse both ways of
/// getting priority, then return the test engine's own permission.
fn refused_workers() {
    let output = this_program("restore_worker_priority")
        .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/dev/null/absent-bus")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Exercise with `dbus-run-session` and the private session bus as system
/// bus, after disabling direct grants for the test program. Hold each retry
/// across a real stream request and check that a refusal doesn't starve
/// another thread.
fn slow_priority_replies() {
    use std::sync::mpsc::{SyncSender, sync_channel};
    assert_eq!(std::env::var("RUSTY_PRIVATE_BUS").as_deref(), Ok("1"));
    assert_eq!(
        std::env::var("DBUS_SYSTEM_BUS_ADDRESS").unwrap(),
        std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap()
    );

    struct Delayed {
        requests: SyncSender<(u64, SyncSender<()>)>,
    }
    #[zbus::interface(name = "org.freedesktop.RealtimeKit1")]
    impl Delayed {
        fn make_thread_realtime(&self, tid: u64, _priority: u32) -> zbus::fdo::Result<()> {
            let (send, wait) = sync_channel(1);
            self.requests.send((tid, send)).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(5));
            Err(zbus::fdo::Error::AccessDenied("refused".into()))
        }
    }

    struct Working(RenderPool);
    impl Kept for Working {
        fn ask(&mut self) -> u32 {
            self.0.workers() as u32
        }
    }
    fn open(_: Request<'_>) -> Result<Opened, String> {
        Ok(Opened {
            keep: Box::new(Working(RenderPool::start(2, true).ok_or("no workers")?)),
            reply: Vec::new(),
        })
    }

    let (requests, received) = sync_channel(8);
    let next = || received.recv_timeout(Duration::from_secs(6)).unwrap();
    let _service = zbus::block_on(
        zbus::connection::Builder::session()
            .serve_at("/org/freedesktop/RealtimeKit1", Delayed { requests })
            .name("org.freedesktop.RealtimeKit1")
            .build(),
    )
    .unwrap();
    let engine = process::engine().unwrap().unwrap();
    let opening = std::thread::spawn(move || {
        // SAFETY: `open` uses no app data.
        unsafe { engine.open(open, b"", std::ptr::null_mut(), Duration::from_secs(10)) }
    });
    let mut started = [0; 2];
    for tid in &mut started {
        let (asked, answer) = next();
        *tid = asked;
        answer.send(()).unwrap();
    }
    let (stream, _) = opening.join().unwrap().unwrap();
    let (first, answer) = next();
    assert_eq!(stream.ask(), Some(0), "ASK waited for priority");
    answer.send(()).unwrap();
    let (second, answer) = next();
    assert_ne!(first, second, "one refusal starved the other worker");
    assert!(started.contains(&first) && started.contains(&second));
    assert!(stream.close(), "CLOSE waited for priority");
    answer.send(()).unwrap();
}

/// Revoke one grant without Rusty's overload handler, like the service's
/// own watchdog. This affects only the test engine's own worker.
fn revoke_worker() {
    let task = std::fs::read_dir("/proc/self/task")
        .unwrap()
        .flatten()
        .find(|task| {
            std::fs::read_to_string(task.path().join("comm"))
                .is_ok_and(|name| name.trim() == "rusty-render-0")
        })
        .unwrap();
    let tid = task.file_name().to_str().unwrap().parse().unwrap();
    let ordinary = libc::sched_param { sched_priority: 0 };
    // SAFETY: the pool keeps the thread alive and the parameter is valid.
    unsafe {
        let reset = libc::sched_getscheduler(tid) & libc::SCHED_RESET_ON_FORK;
        assert_eq!(
            libc::sched_setscheduler(tid, libc::SCHED_OTHER | reset, &ordinary),
            0
        );
    }
    assert!(!realtime::query_thread_scheduler(tid).is_realtime());
}

const PRIORITY_BLOCKS: usize = 6;
type PrioritySong = (RenderEngine, [[f32; BLOCK * 2]; PRIORITY_BLOCKS]);

fn restore_worker_priority() {
    let process = process::engine().unwrap().unwrap();
    let assets = shared(scenes::Assets::new);
    let mut reference = Player::here(shared(|| beat(&assets)));
    reference.start();
    reference.blocks(PRIORITY_BLOCKS);
    assert!(reference.output.iter().any(|sample| sample.abs() > 0.01));

    let (mut controller, engine) = create_engine(shared(|| beat(&assets)));
    for command in scenes::start_commands() {
        controller.immediate(command).unwrap();
    }
    let mut song = shared(|| Box::new((engine, [[0.0_f32; BLOCK * 2]; PRIORITY_BLOCKS])));
    // SAFETY: only the handler uses the shared song until it answers. It
    // removes the pool before returning and keeps no reference to the song.
    let (_stream, _) = unsafe {
        process.open(
            open_without_priority,
            b"",
            std::ptr::from_mut(&mut *song).cast(),
            Duration::from_secs(15),
        )
    }
    .expect("workers recover in the same stream");
    assert!(
        song.1
            .iter()
            .flatten()
            .zip(&reference.output)
            .all(|(a, b)| a.to_bits() == b.to_bits()),
        "priority changes must not change the sound"
    );
}

fn open_without_priority(request: Request<'_>) -> Result<Opened, String> {
    struct Nothing;
    impl Kept for Nothing {}
    let mut permission = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: a valid output struct, in this test's engine process only.
    unsafe { assert_eq!(libc::getrlimit(libc::RLIMIT_RTPRIO, &mut permission), 0) };
    let ordinary = libc::rlimit {
        rlim_cur: 0,
        rlim_max: permission.rlim_max,
    };
    // SAFETY: only lower the child's soft limit, not the hard limit.
    unsafe { assert_eq!(libc::setrlimit(libc::RLIMIT_RTPRIO, &ordinary), 0) };
    let pool = RenderPool::start(2, true).ok_or("both refused workers exited")?;
    // SAFETY: the app lends this song exclusively for the duration of open.
    let (engine, blocks) = unsafe { &mut *request.shared.cast::<PrioritySong>() };
    engine.set_render_pool(Some(pool));
    let play = |engine: &mut RenderEngine, index: usize, out: &mut [f32]| {
        let now = (index * BLOCK) as u64 * 1_000_000_000 / u64::from(RATE);
        engine.process_interleaved_at(out, 2, now);
    };
    assert_eq!(engine.render_workers(), 0, "ordinary workers must sit out");
    play(engine, 0, &mut blocks[0]);
    // SAFETY: restore the same child's previous soft limit.
    unsafe { assert_eq!(libc::setrlimit(libc::RLIMIT_RTPRIO, &permission), 0) };
    let can_restore = permission.rlim_cur >= realtime::DEFAULT_RT_PRIORITY as libc::rlim_t
        || std::env::var_os("RUSTY_REQUIRE_RT_TEST").is_some();
    for (index, out) in blocks.iter_mut().enumerate().skip(1) {
        if can_restore && index % 2 == 1 {
            let until = Instant::now() + Duration::from_secs(5);
            while engine.render_workers() != 2 {
                assert!(Instant::now() < until, "workers never joined");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        if can_restore && index == 2 {
            revoke_worker();
        }
        if index == 4 {
            // SAFETY: deliver the warning synchronously to this engine only.
            unsafe { assert_eq!(libc::raise(libc::SIGXCPU), 0) };
            assert_eq!(engine.render_workers(), 0, "demoted workers must sit out");
        }
        play(engine, index, out);
        if can_restore && index == 2 {
            let until = Instant::now() + Duration::from_millis(800);
            while engine.render_workers() != 1 {
                assert!(Instant::now() < until, "revocation went unnoticed");
                std::thread::yield_now();
            }
        }
    }
    engine.set_render_pool(None);
    Ok(Opened {
        keep: Box::new(Nothing),
        reply: Vec::new(),
    })
}

/// Runs in the engine process: ask for more threads than RealtimeKit answers
/// for, then wait until it gives the first refused one its priority after all.
fn use_up_requests(_: Request<'_>) -> Result<Opened, String> {
    struct Nothing;
    impl Kept for Nothing {}
    let ran = std::thread::spawn(|| {
        for asked in 1..60 {
            let thread = std::thread::spawn(move || {
                let tid = realtime::current_kernel_tid();
                let status = realtime::request_realtime_for_tid(tid, 5);
                if status == realtime::PriorityStatus::GrantedDirect {
                    return Some("not tested: priority needs no RealtimeKit here".to_owned());
                }
                if status.is_realtime() {
                    return None;
                }
                let refused = Instant::now();
                while !realtime::query_thread_scheduler(tid).is_realtime() {
                    if refused.elapsed() > Duration::from_secs(40) {
                        return Some(format!("never: {status:?}"));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                let after = refused.elapsed();
                Some(format!(
                    "granted {after:?} after request {asked} was refused"
                ))
            });
            if let Some(said) = thread.join().unwrap() {
                return said;
            }
        }
        "nothing was refused".to_owned()
    });
    Ok(Opened {
        keep: Box::new(Nothing),
        reply: ran.join().map_err(|_| "it panicked")?.into_bytes(),
    })
}

/// Uses up what this account may ask of RealtimeKit for 20 seconds, so it only
/// runs by hand: `prlimit --rtprio=0:0 -- <program> --one a_refused_thread_is_asked_for_again`.
fn asks_again() {
    let engine = process::engine().unwrap().unwrap();
    // SAFETY: `use_up_requests` uses nothing.
    let (_stream, reply) = unsafe {
        engine.open(
            use_up_requests,
            b"",
            std::ptr::null_mut(),
            Duration::from_secs(60),
        )
    }
    .unwrap();
    let reply = String::from_utf8(reply).unwrap();
    println!("{reply}");
    assert!(reply.starts_with("granted"), "{reply}");
}

/// The kernel's count goes on where it was when a thread never sleeps. Takes
/// minutes, so it only runs by hand: `--one never_sleeps`.
fn never_sleeps() {
    assert_overload(
        Duration::from_secs(240),
        "during false, warns true, after false",
    );
}

fn assert_overload(busy: Duration, expected: &str) {
    let engine = process::engine().unwrap().unwrap();
    let args = (busy.as_millis() as u64).to_ne_bytes();
    let limit = busy + Duration::from_secs(10);
    // SAFETY: `overload` uses nothing.
    let (_stream, reply) = unsafe { engine.open(overload, &args, std::ptr::null_mut(), limit) }
        .expect("the engine process survives");
    let reply = String::from_utf8(reply).unwrap();
    if reply == "refused" {
        assert!(
            std::env::var_os("RUSTY_REQUIRE_RT_TEST").is_none(),
            "the engine did not get real-time priority"
        );
        eprintln!("not tested: this account gets no real-time priority");
        return;
    }
    assert_eq!(reply, expected);
}

fn maps_pages_first() {
    let assets = shared(scenes::Assets::new);
    let clip = |seed: usize| {
        let audio: Arc<[StereoFrame]> = (0..RATE as usize * 20)
            .map(|frame| {
                let value = ((frame * seed) % 997) as f32 / 997.0 - 0.5;
                StereoFrame {
                    left: value,
                    right: -value,
                }
            })
            .collect();
        let mut builder = GraphBuilder::new(RATE);
        let source = Source::Samples {
            frames: audio,
            start_frame: 0,
        };
        builder
            .add_node(NodeSpec::audio(1, source))
            .route(1, 9, 0.5);
        builder.add_node(NodeSpec::master(9));
        builder.build().unwrap()
    };
    let mut player = Player::engine_process(shared(|| beat(&assets)), 0);
    player.start();
    player.blocks(100);
    let mut worst = 0;
    for revision in 2..12 {
        let graph = shared(|| clip(revision));
        assert!(
            player
                .controller
                .replace_graph_live(graph, revision as u64)
                .is_ok()
        );
        for _ in 0..200 {
            player.blocks(1);
            worst = worst.max(player.card().faults.load(Ordering::Relaxed));
        }
    }
    assert!(worst <= 4, "{worst} page faults in one block");
}

/// What `measure_cores` lends for one run.
struct Paced {
    engine: RenderEngine,
    workers: usize,
    /// Frames per callback.
    frames: usize,
    /// Per block: how long it took, and how long after its start time the
    /// block was finished. Both in ns.
    took: Vec<u32>,
    done: Vec<u32>,
    /// Processor time of all audio threads together, in ms.
    cpu: u64,
}

/// Runs in the engine process: render `took.capacity()` callbacks at the pace of
/// a sound card, with the priority and the workers a stream gets.
fn play_paced(request: Request<'_>) -> Result<Opened, String> {
    struct Nothing;
    impl Kept for Nothing {}
    struct Lent(NonNull<Paced>);
    // SAFETY: the app leaves the engine alone until this call has answered,
    // and only the thread below uses it meanwhile.
    unsafe impl Send for Lent {}
    impl Lent {
        /// Takes all of `self`, so that a closure moves the whole.
        fn paced(self) -> NonNull<Paced> {
            self.0
        }
    }
    let lent = Lent(NonNull::new(request.shared.cast::<Paced>()).ok_or("no engine")?);
    let callback = std::thread::Builder::new().name("callback".into());
    let ran = callback.spawn(move || {
        // SAFETY: as above.
        let paced = unsafe { &mut *lent.paced().as_ptr() };
        let pool = RenderPool::start(paced.workers, true);
        let workers = pool.as_ref().map_or(0, RenderPool::workers);
        paced.engine.set_render_pool(pool);
        let tid = realtime::current_kernel_tid();
        let status = realtime::request_realtime_for_tid(tid, realtime::DEFAULT_RT_PRIORITY);
        let period = Duration::from_nanos(paced.frames as u64 * 1_000_000_000 / u64::from(RATE));
        let mut out = vec![0.0_f32; paced.frames * 2];
        let mut due = Instant::now() + period;
        for block in 0..paced.took.capacity() {
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
            let started = Instant::now();
            let now_ns = block as u64 * period.as_nanos() as u64;
            paced.engine.process_interleaved_at(&mut out, 2, now_ns);
            paced.took.push(started.elapsed().as_nanos() as u32);
            paced.done.push(due.elapsed().as_nanos() as u32);
            due += period;
        }
        let threads;
        (paced.cpu, threads) = thread_times();
        paced.engine.set_render_pool(None);
        format!("{status:?}, {workers} workers; {threads}")
    });
    let reply = ran
        .map_err(|error| error.to_string())?
        .join()
        .map_err(|_| "the callback panicked")?;
    Ok(Opened {
        keep: Box::new(Nothing),
        reply: reply.into_bytes(),
    })
}

fn cpu_ms(ticks: u64, hz: u64) -> u64 {
    (u128::from(ticks) * 1000 / u128::from(hz)) as u64
}

fn cpu_time_uses_the_host_clock() {
    assert_eq!(cpu_ms(125, 250), 500);
    assert_eq!(cpu_ms(1024, 1024), 1000);
}

/// The CPU time of the audio threads in ms, then each one's name, scheduling
/// class, last processor and CPU time.
fn thread_times() -> (u64, String) {
    // SAFETY: sysconf reads a process-independent constant without pointers.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    assert!(hz > 0, "could not read Linux CPU clock frequency");
    let hz = hz as u64;
    let (mut total, mut threads) = (0, Vec::new());
    for task in std::fs::read_dir("/proc/self/task").unwrap().flatten() {
        let Ok(stat) = std::fs::read_to_string(task.path().join("stat")) else {
            continue;
        };
        let (name, rest) = stat.rsplit_once(") ").unwrap();
        let name = name.split_once('(').unwrap().1;
        let field: Vec<&str> = rest.split(' ').collect();
        let ticks: u64 = field[11].parse::<u64>().unwrap() + field[12].parse::<u64>().unwrap();
        if name == "callback" || name.starts_with("rusty-render") {
            let (cpu, policy) = (field[36], field[38]);
            total += ticks;
            threads.push(format!(
                "{name} cpu{cpu} policy{policy} {}ms",
                cpu_ms(ticks, hz)
            ));
        }
    }
    threads.sort();
    (cpu_ms(total, hz), threads.join(", "))
}

/// Block times and processor time with the workers this account gets against
/// none, at the pace of a sound card. Takes minutes, so it only runs by hand, in
/// a release build:
/// `prlimit --rtprio=0:0 -- <program> --one measure_cores`.
fn measure_cores() {
    fn invalid(name: &str) -> ! {
        eprintln!("invalid {name}: use a whole number in range and allow at least one callback");
        std::process::exit(2);
    }
    let number = |name: &str, or: usize| match std::env::var(name) {
        Ok(text) => text.parse().unwrap_or_else(|_| invalid(name)),
        Err(std::env::VarError::NotPresent) => or,
        Err(_) => invalid(name),
    };
    let positive = |name: &str, or| match number(name, or) {
        0 => invalid(name),
        value => value,
    };
    let pairs = positive("RUSTY_MEASURE_PAIRS", 5);
    let frames = positive("RUSTY_MEASURE_FRAMES", BLOCK);
    let seconds = positive("RUSTY_MEASURE_SECONDS", 20);
    // Leave room for setup and teardown in the ten-minute OPEN deadline.
    if seconds >= 600 {
        invalid("RUSTY_MEASURE_SECONDS");
    }
    let blocks = seconds * RATE as usize / frames;
    if blocks == 0 {
        invalid("RUSTY_MEASURE_FRAMES");
    }
    let all = number(
        "RUSTY_MEASURE_WORKERS",
        daw_engine::parallel::playback_workers(),
    );
    if all > daw_engine::parallel::MAX_WORKERS {
        invalid("RUSTY_MEASURE_WORKERS");
    }
    let only = match number("RUSTY_MEASURE_TRACKS", 0) {
        tracks @ (0 | 16 | 48 | 96) => tracks as u32,
        _ => invalid("RUSTY_MEASURE_TRACKS"),
    };
    let period = frames as f64 * 1e6 / f64::from(RATE);
    println!(
        "{blocks} callbacks of {frames} frames per run, period {period:.0} us, 0 against {all} workers"
    );
    let assets = shared(scenes::Assets::new);
    for (scene, tracks, live) in [
        ("16 tracks, live notes and edits", 16, true),
        ("48 tracks", 48, false),
        ("48 tracks, live notes and edits", 48, true),
        ("96 tracks, live notes and edits", 96, true),
    ] {
        if only != 0 && only != tracks {
            continue;
        }
        let mut ratios = Vec::new();
        // Without and with workers: p99, p99.9 and the share of one processor.
        let mut medians: [[Vec<f64>; 3]; 2] = Default::default();
        for pair in 0..pairs {
            let mut p99 = [0.0; 2];
            for side in [pair % 2, 1 - pair % 2] {
                let (run, threads) =
                    paced_run(&assets, (tracks, live), side * all, (frames, blocks));
                let at = |list: &[u32], part: f64| {
                    f64::from(list[((list.len() - 1) as f64 * part) as usize]) / 1e3
                };
                let (took, done) = (&run.took, &run.done);
                let late = done.iter().filter(|&&ns| f64::from(ns) / 1e3 > period);
                let cpu = 100.0 * run.cpu as f64 * 1e3 / (blocks as f64 * period);
                println!(
                    "{scene} | {} | p50 {:.0} p99 {:.0} p99.9 {:.0} max {:.0} us | done p99.9 {:.0} max {:.0} us | {} late | cpu {cpu:.1}% | {threads}",
                    side * all,
                    at(took, 0.5),
                    at(took, 0.99),
                    at(took, 0.999),
                    at(took, 1.0),
                    at(done, 0.999),
                    at(done, 1.0),
                    late.count(),
                );
                p99[side] = at(took, 0.99);
                for (list, value) in medians[side]
                    .iter_mut()
                    .zip([p99[side], at(took, 0.999), cpu])
                {
                    list.push(value);
                }
            }
            ratios.push(100.0 * (p99[1] / p99[0] - 1.0));
        }
        ratios.sort_by(f64::total_cmp);
        let [without, with] = medians.map(|side| {
            side.map(|mut list| {
                list.sort_by(f64::total_cmp);
                list[pairs / 2]
            })
        });
        println!(
            "== {scene}: p99 {:.0} -> {:.0} us ({:+.0}%, {:+.0}% to {:+.0}% in {pairs} pairs), p99.9 {:.0} -> {:.0} us, audio threads {:.1}% -> {:.1}% of one processor",
            without[0],
            with[0],
            ratios[pairs / 2],
            ratios[0],
            ratios[pairs - 1],
            without[1],
            with[1],
            without[2],
            with[2],
        );
    }
}

/// The run with its times sorted, and what the threads did.
fn paced_run(
    assets: &scenes::Assets,
    (tracks, live): (u32, bool),
    workers: usize,
    (frames, blocks): (usize, usize),
) -> (Box<Paced>, String) {
    let schedule = shared(|| scenes::beat_schedule(tracks, 4));
    let graph = |revision| shared(|| scenes::beat_graph(tracks, assets, &schedule, revision));
    let first = graph(1);
    let (mut controller, lent) = shared(|| {
        let (controller, engine) = create_engine(first);
        let lent = Box::new(Paced {
            engine,
            workers,
            frames,
            took: Vec::with_capacity(blocks),
            done: Vec::with_capacity(blocks),
            cpu: 0,
        });
        (controller, Box::into_raw(lent))
    });
    for command in scenes::start_commands() {
        controller.immediate(command).unwrap();
    }
    let process = process::engine().unwrap().expect("an engine process");
    let ended = AtomicBool::new(false);
    let targets = scenes::live_midi_targets(tracks);
    let reply = std::thread::scope(|scope| {
        scope.spawn(|| {
            let sender = controller.live_midi_sender();
            let mut step = 0_usize;
            while live && !ended.load(Ordering::Acquire) {
                step += 1;
                let node = targets[step % targets.len()];
                let pitch = 48 + (step % 24) as u8;
                for message in [
                    LiveMidiMessage::NoteOn(pitch, 90),
                    LiveMidiMessage::NoteOff(pitch.wrapping_sub(3)),
                ] {
                    sender.send(TimedLiveMidi {
                        time_ns: 0,
                        node,
                        channel: 0,
                        message,
                        generation: 0,
                        delivery_id: 0,
                    });
                }
                if step.is_multiple_of(50) {
                    let revision = 1 + step as u64 / 50;
                    let next = graph(revision);
                    process::publish();
                    let _ = controller.replace_graph_live(next, revision);
                }
                controller.collect_retired();
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        // SAFETY: `play_paced` takes a `Paced` in shared memory and is done
        // with it when it answers.
        let opened =
            unsafe { process.open(play_paced, b"", lent.cast(), Duration::from_secs(600)) };
        ended.store(true, Ordering::Release);
        opened.expect("the engine process survives").1
    });
    // SAFETY: from `Box::into_raw`, and the engine process is done with it.
    let mut run = unsafe { Box::from_raw(lent) };
    run.took.sort_unstable();
    run.done.sort_unstable();
    (run, String::from_utf8(reply).unwrap())
}
