// SPDX-License-Identifier: GPL-3.0-or-later
//! A panic inside the render callback must not take the process down: the
//! stream outputs silence and the UI sees the flag.
use daw_engine::{
    AudioGraph, EngineCommand, GraphBuilder, Instrument, NodeSpec, Source, StreamHealth,
    create_engine, parallel::RenderPool,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Debug)]
struct Exploding;

impl Instrument for Exploding {
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        left.fill(0.5);
        right.fill(0.5);
        panic!("test instrument blew up");
    }
    fn note_on(&mut self, _: u8, _: u8) {}
    fn note_off(&mut self, _: u8) {}
    fn pitch_bend(&mut self, _: u16) {}
    fn control_change(&mut self, _: u8, _: u8) {}
    fn program_change(&mut self, _: u8) {}
    fn all_notes_off(&mut self) {}
    fn reset(&mut self) {}
}

#[test]
fn a_panicking_instrument_leaves_the_process_alive_silent_and_flagged() {
    let mut node = NodeSpec::midi(1);
    node.source = Source::SoundFont {
        instrument: Box::new(Exploding),
    };
    let mut builder = GraphBuilder::new(48_000);
    builder.add_node(node).add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let health = StreamHealth::default();
    // Keep the default hook from printing the expected panic in test output.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut output = [1.0_f32; 256];
    health.guarded_process(&mut engine, &mut output, 2);
    std::panic::set_hook(previous);
    assert!(health.panicked.load(Ordering::Relaxed));
    assert!(output.iter().all(|sample| *sample == 0.0));
    // Later callbacks stay silent without calling into the engine again.
    let mut next = [1.0_f32; 256];
    health.guarded_process(&mut engine, &mut next, 2);
    assert!(next.iter().all(|sample| *sample == 0.0));
}

/// Which render threads have entered [`Meeting::render`], and which left it.
#[derive(Debug, Default)]
struct Threads {
    audio_entered: AtomicBool,
    worker_entered: AtomicBool,
    /// Frames the worker finished rendering in its node.
    worker_frames: AtomicUsize,
    worker_panicked: AtomicBool,
}

/// Two of these on one level hold each other until the audio thread and the
/// pool's worker are both inside a node, then the chosen side panics.
#[derive(Debug)]
struct Meeting {
    threads: Arc<Threads>,
    worker_panics: bool,
}

impl Instrument for Meeting {
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        left.fill(0.5);
        right.fill(0.5);
        let on_worker = std::thread::current()
            .name()
            .is_some_and(|name| name.starts_with("rusty-render-"));
        let (mine, other) = if on_worker {
            (&self.threads.worker_entered, &self.threads.audio_entered)
        } else {
            (&self.threads.audio_entered, &self.threads.worker_entered)
        };
        mine.store(true, Ordering::Release);
        let waiting = Instant::now();
        while !other.load(Ordering::Acquire) {
            assert!(waiting.elapsed() < TIMEOUT, "the other thread never came");
            std::thread::yield_now();
        }
        if on_worker == self.worker_panics {
            self.threads
                .worker_panicked
                .store(on_worker, Ordering::Release);
            std::panic::resume_unwind(Box::new("test node blew up"));
        }
        if on_worker {
            std::thread::sleep(Duration::from_millis(50));
            self.threads
                .worker_frames
                .fetch_add(left.len(), Ordering::Release);
        }
    }
    fn note_on(&mut self, _: u8, _: u8) {}
    fn note_off(&mut self, _: u8) {}
    fn pitch_bend(&mut self, _: u16) {}
    fn control_change(&mut self, _: u8, _: u8) {}
    fn program_change(&mut self, _: u8) {}
    fn all_notes_off(&mut self) {}
    fn reset(&mut self) {}
}

/// The smallest block that uses the pool; a single frame renders alone.
const FRAMES: usize = 2;
const TIMEOUT: Duration = Duration::from_secs(5);

fn meeting_graph(worker_panics: bool) -> (AudioGraph, Arc<Threads>) {
    let threads = Arc::new(Threads::default());
    let mut builder = GraphBuilder::new(48_000);
    for id in [1, 2] {
        let mut node = NodeSpec::midi(id);
        node.source = Source::SoundFont {
            instrument: Box::new(Meeting {
                threads: Arc::clone(&threads),
                worker_panics,
            }),
        };
        builder.add_node(node);
    }
    builder.add_node(NodeSpec::master(3));
    builder.route(1, 3, 1.0);
    builder.route(2, 3, 1.0);
    (builder.build().unwrap(), threads)
}

/// Run `work` on its own thread, so a hang fails the test instead of
/// stopping the whole run.
fn finishes<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, result) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(work());
    });
    result
        .recv_timeout(TIMEOUT * 2)
        .expect("rendering must return after a node panics")
}

/// Render two guarded callbacks on a one-worker pool, then drop the engine.
/// Returns whether each was silent, the flag, and whether the worker had left
/// its node when the first callback returned.
fn guarded_pool_callbacks(worker_panics: bool) -> ([bool; 2], bool, bool) {
    finishes(move || {
        let (graph, threads) = meeting_graph(worker_panics);
        let (mut controller, mut engine) = create_engine(graph);
        engine.set_render_pool(RenderPool::start_offline(1));
        assert_eq!(engine.render_workers(), 1);
        controller.immediate(EngineCommand::Play).unwrap();
        let health = StreamHealth::default();
        let mut worker_left = false;
        let silent = [0, 1].map(|callback| {
            let mut output = [1.0_f32; FRAMES * 2];
            health.guarded_process(&mut engine, &mut output, 2);
            if callback == 0 {
                worker_left = threads.worker_frames.load(Ordering::Acquire) == FRAMES;
                assert_eq!(
                    threads.worker_panicked.load(Ordering::Acquire),
                    worker_panics
                );
            }
            output.iter().all(|sample| *sample == 0.0)
        });
        (silent, health.panicked.load(Ordering::Relaxed), worker_left)
    })
}

#[test]
fn a_panic_on_a_render_worker_silences_and_flags_the_stream() {
    let (silent, panicked, _) = guarded_pool_callbacks(true);
    assert!(panicked);
    assert_eq!(silent, [true, true]);
}

/// The graph may be dropped once the callback returns, so no worker may still
/// be rendering one of its nodes.
#[test]
fn a_panic_on_the_audio_thread_waits_for_the_workers() {
    let (silent, panicked, worker_left) = guarded_pool_callbacks(false);
    assert!(panicked);
    assert_eq!(silent, [true, true]);
    assert!(worker_left, "a worker was still rendering the graph");
}

/// Export has no guard of its own: the panic reaches its thread, as it does
/// without a pool, instead of leaving the export running forever.
#[test]
fn a_panic_on_an_offline_worker_ends_the_render() {
    let panicked = finishes(|| {
        let (graph, threads) = meeting_graph(true);
        let (mut controller, mut engine) = create_engine(graph);
        engine.set_render_pool(RenderPool::start_offline(1));
        controller.immediate(EngineCommand::Play).unwrap();
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.process_interleaved_unclamped(&mut [0.0; FRAMES * 2], 2);
        }));
        ended.is_err() && threads.worker_panicked.load(Ordering::Acquire)
    });
    assert!(panicked);
}
