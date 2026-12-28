// SPDX-License-Identifier: GPL-3.0-or-later
//! Parking workers between callbacks must not delay dispatch until the audio
//! thread returns from rendering the first node.

use daw_engine::{
    EngineCommand, GraphBuilder, Instrument, NodeSpec, RenderEngine, Source, create_engine,
    parallel::RenderPool,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

const FRAMES: usize = 128;
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Default)]
struct Hall {
    /// The tracks are heavy in this block.
    heavy: AtomicBool,
    inside: AtomicUsize,
    on_workers: AtomicUsize,
}

/// A track that costs nothing until the hall is heavy. Then it holds its
/// thread until all `tracks` of the level render at the same time, which takes
/// one thread for each.
#[derive(Debug)]
struct Together {
    hall: Arc<Hall>,
    tracks: usize,
    /// A block can reach an instrument in several slices. Only one waits.
    met: bool,
}

impl Instrument for Together {
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        left.fill(0.1);
        right.fill(0.1);
        if self.met || !self.hall.heavy.load(Ordering::Acquire) {
            return;
        }
        self.met = true;
        let on_worker = std::thread::current()
            .name()
            .is_some_and(|name| name.starts_with("rusty-render-"));
        if on_worker {
            self.hall.on_workers.fetch_add(1, Ordering::Relaxed);
        }
        self.hall.inside.fetch_add(1, Ordering::AcqRel);
        let waiting = Instant::now();
        while self.hall.inside.load(Ordering::Acquire) < self.tracks {
            assert!(waiting.elapsed() < TIMEOUT, "no worker came to help");
            std::thread::yield_now();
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

fn engine_with(tracks: usize) -> (RenderEngine, Arc<Hall>) {
    let hall = Arc::new(Hall::default());
    let mut graph = GraphBuilder::new(48_000);
    let master = tracks as u32 + 1;
    for id in 1..=tracks as u32 {
        let mut node = NodeSpec::midi(id);
        node.source = Source::SoundFont {
            instrument: Box::new(Together {
                hall: Arc::clone(&hall),
                tracks,
                met: false,
            }),
        };
        graph.add_node(node);
        graph.route(id, master, 1.0);
    }
    graph.add_node(NodeSpec::master(master));
    let (mut controller, mut engine) = create_engine(graph.build().unwrap());
    engine.set_render_pool(RenderPool::start_offline(3));
    assert_eq!(engine.render_workers(), 3);
    controller.immediate(EngineCommand::Play).unwrap();
    (engine, hall)
}

fn play(engine: &mut RenderEngine, blocks: usize) {
    let mut out = [0.0_f32; FRAMES * 2];
    for _ in 0..blocks {
        engine.process_interleaved(&mut out, 2);
    }
}

#[test]
fn a_sudden_load_gets_help_while_its_first_track_still_renders() {
    for tracks in [2, 3, 4] {
        let (mut engine, hall) = engine_with(tracks);
        // Render a quiet passage before the first block that needs help.
        play(&mut engine, 3_000);
        hall.heavy.store(true, Ordering::Release);
        play(&mut engine, 1);
        assert!(hall.on_workers.load(Ordering::Relaxed) >= tracks - 1);
    }
}
