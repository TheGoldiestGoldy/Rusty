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
    ArrangementSequencer, AudioGraph, Controller, EngineCommand, GraphBuilder, NativeKind,
    NativeParamHandle, NativeParamStore, NodeSpec, RenderEngine, Source, StereoFrame,
    TimedLiveMidi, build_native_instrument, create_engine,
    live_plugin::LiveMidiMessage,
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
    ("edits_during_playback_sound_the_same", edits_sound_the_same),
    ("session_launches_sound_the_same", launches_sound_the_same),
    ("render_workers_sound_the_same", workers_sound_the_same),
    ("a_knob_reaches_the_engine_process", knobs_sound_the_same),
    ("a_take_is_the_same_recording", takes_are_the_same),
    ("every_lost_engine_is_reported", reports_each_loss),
    (
        "a_killed_engine_leaves_the_app_and_the_song",
        survives_a_kill,
    ),
    ("a_crash_in_the_callback_is_contained", survives_a_crash),
    ("an_engine_that_does_not_answer_is_stopped", stops_a_hang),
    (
        "a_panicking_open_reports_loss_not_refusal",
        panicking_open_is_lost,
    ),
    ("an_engine_that_keeps_crashing_is_given_up", gives_up),
    ("a_refused_stream_gives_its_engine_back", survives_a_refusal),
    ("closing_streams_returns_all_memory", returns_all_memory),
    ("nothing_outlives_the_app", ends_with_the_app),
    ("overload_costs_priority_and_not_the_engine", steps_down),
    (
        "new_audio_costs_the_callback_no_page_faults",
        maps_pages_first,
    ),
    (
        "a_rehearsal_finds_what_the_engine_process_cannot_use",
        rehearsals_find_mistakes,
    ),
];

/// Run by other tests in a copy of the program.
const HELPERS: &[(&str, fn())] = &[
    ("hold_an_engine", hold_an_engine),
    ("never_sleeps", never_sleeps),
    ("rehearse_shared_audio", || rehearse_reading(shared(audio))),
    ("rehearse_private_audio", || rehearse_reading(audio())),
    ("rehearse_a_private_meter", rehearse_a_private_meter),
    ("rehearse_a_late_static", rehearse_a_late_static),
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
fn rehearsals_find_mistakes() {
    for (helper, finding) in [
        ("rehearse_shared_audio", None),
        ("rehearse_changing_shared_data", None),
        ("rehearse_a_song", None),
        ("rehearse_while_the_app_records", None),
        ("rehearse_allocating", None),
        (
            "rehearse_private_audio",
            Some("40 bytes into 4000 bytes of the app"),
        ),
        (
            "rehearse_a_private_meter",
            Some("0 bytes into 4 bytes of the app"),
        ),
        (
            "rehearse_dropping_a_private_clip",
            Some("0 bytes into 4000 bytes of the app"),
        ),
        ("rehearse_a_late_static", Some("sounds different")),
    ] {
        let mut run = this_program(helper);
        let run = run.env("RUSTY_SHARED_AUDIT", "1").output().unwrap();
        let said = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.success(), finding.is_none(), "{helper}: {said}");
        assert!(
            finding.is_none_or(|text| said.contains(text)),
            "{helper}: {said}"
        );
    }
}

/// The copies must not change what is really playing: the queues, the graph and
/// everything else that the app and the engine share.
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
fn rehearse_dropping_a_private_clip() {
    let mut clip = Some(vec![1.0_f32; 1000]);
    process::rehearse("a clip", &[], &mut || {
        drop(clip.take());
        0
    });
}

/// Memory that the engine process allocates for itself is its own.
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

/// Playing with rehearsals gives the same sound as playing without.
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

fn audio() -> Vec<f32> {
    (0..1000).map(|index| index as f32).collect()
}

fn rehearse_reading(audio: Vec<f32>) {
    process::rehearse("a clip", &[], &mut || {
        audio[10..]
            .iter()
            .map(|sample| u64::from(sample.to_bits()))
            .sum()
    });
}

fn rehearse_a_private_meter() {
    let meter = Box::new(AtomicU32::new(0));
    process::rehearse("a meter", &[], &mut || {
        meter.store(1, Ordering::Relaxed);
        0
    });
}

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
        let (stream, reply) = unsafe {
            process.open(
                play_card,
                b"",
                card.as_ptr().cast(),
                Duration::from_secs(10),
            )
        }
        .expect("the stream opens");
        assert_eq!(reply, b"playing");
        assert_eq!(stream.ask(), Some(BLOCK as u32));
        let how = How::EngineProcess {
            process,
            stream: Some(stream),
            card,
        };
        Self::new(controller, how)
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
    process::go_on(first.pid());
    assert_eq!(process::lost(), None);
    let next = process::engine().unwrap().unwrap();
    process::go_on(first.pid());
    end(&next);
    assert_eq!(process::lost(), Some(next.pid()));
    process::engine().unwrap().unwrap();
    assert_eq!(process::lost(), None);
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
    let stat = std::fs::read_to_string(format!("/proc/{engine}/stat")).unwrap();
    let helper: i32 = stat
        .rsplit(") ")
        .next()
        .and_then(|rest| rest.split(' ').nth(1))
        .and_then(|parent| parent.parse().ok())
        .unwrap();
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
