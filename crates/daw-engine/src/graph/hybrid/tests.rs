// SPDX-License-Identifier: GPL-3.0-or-later
//! Playback with read-ahead workers equals playback without them, bit for bit,
//! whether pages are ready, late or never come.
use super::*;
use crate::effects::EffectRack;
use crate::engine::{
    Controller, EngineCommand, RenderEngine, ScheduledCommand, create_engine,
    create_playback_engine,
};
use crate::graph::{
    BeatsLaneClip, ClipPlayback, GraphBuilder, LaneClip, LaneClipPlacement, NodeSpec,
};
use crate::monitor::{MonitorCursor, RecordingMonitor};
use crate::session::{SessionClock, SessionLane};
use assert_no_alloc::assert_no_alloc;
use daw_core::CrossfadeCurve;
use daw_core::model::{BuiltinEffect, BuiltinEffectKind};
use std::time::Instant;

mod bench;

const RATE: u32 = 48_000;
const MASTER: u32 = 900;
const INPUT: u32 = 901;

fn noise(seed: u32, frames: usize) -> Arc<[StereoFrame]> {
    let mut state = seed;
    (0..frames)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let value = (state >> 9) as f32 / (1 << 22) as f32 - 1.0;
            StereoFrame {
                left: value * 0.4,
                right: value * -0.3,
            }
        })
        .collect()
}

fn clip(audio: &Arc<[StereoFrame]>, start: u64, end: u64) -> LaneClip {
    LaneClip {
        frames: Arc::clone(audio),
        start_frame: start,
        end_frame: end,
        source_offset_frames: 0,
        gain: 0.7,
        fade_in_frames: 41,
        fade_out_frames: 29,
        crossfade_frames: 0,
        crossfade_curve: CrossfadeCurve::EqualPower,
        play: ClipPlayback::NORMAL,
    }
}

/// Every kind of clip a worker may read: overlaps with and without a
/// crossfade, a gap, reversed and pitched audio, and one that outlasts its file.
fn busy_lane(track: u32, audio: &Arc<[StereoFrame]>) -> Source {
    let shift = u64::from(track) * 7;
    let mut crossfaded = clip(audio, 2_700 + shift, 6_100);
    crossfaded.crossfade_frames = u64::MAX;
    crossfaded.source_offset_frames = 500;
    let mut reversed = clip(audio, 3_500, 5_000 + shift);
    reversed.play = ClipPlayback::new(true, 1.0);
    let mut pitched = clip(audio, 6_400 + shift, 9_000);
    pitched.play = ClipPlayback::new(false, 1.37);
    Source::clip_lane(vec![
        clip(audio, shift, 3_000),
        crossfaded,
        reversed,
        pitched,
        clip(audio, 8_100, 40_000),
    ])
}

/// A device that would reveal a block that ran twice, ran late or did not run.
fn compressor() -> EffectRack {
    let mut compressor = BuiltinEffect::new(BuiltinEffectKind::Compressor);
    compressor.threshold_db = -24.0;
    EffectRack::prepare(&[compressor], RATE)
}

/// Tracks into a master with a compressor. The first has one of its own, the
/// second an empty Session lane. A new `seed` is an edit of every clip. With a
/// live `input` the master has no compressor, so that its first sample stays
/// recognizable.
fn song(tracks: u32, seed: u32, input: Option<Source>) -> AudioGraph {
    let audio = noise(seed, 20_000);
    let mut builder = GraphBuilder::new(RATE);
    for id in 1..=tracks {
        let mut node = NodeSpec::audio(id, busy_lane(id, &audio));
        node.state_key = u64::from(seed);
        if id == 1 {
            node.effects = compressor();
        } else if id == 2 {
            let clock = SessionClock::new(&daw_core::TempoMap::default(), RATE).unwrap();
            node.session = Some(SessionLane::new(Arc::new(clock), 0, Vec::new(), None));
        }
        builder
            .add_node(node)
            .route(id, MASTER, 0.8 / tracks as f32);
    }
    let mut master = NodeSpec::master(MASTER);
    if let Some(input) = input {
        builder
            .add_node(NodeSpec::audio(INPUT, input))
            .route(INPUT, MASTER, 1.0);
    } else {
        master.effects = compressor();
    }
    builder.add_node(master);
    builder.build().unwrap()
}

/// The pages of the graph's lanes, in node order.
fn pages_of(graph: &AudioGraph) -> Vec<Arc<Pages>> {
    let lanes = graph.nodes.iter().filter_map(|node| match &node.source {
        Source::ClipLane(lane) => lane.prefetch.clone(),
        _ => None,
    });
    lanes.collect()
}

fn controls_of(workers: &PlaybackWorkers) -> Vec<Arc<Control>> {
    let controls = workers.workers.iter();
    controls.map(|worker| Arc::clone(&worker.control)).collect()
}

/// (hits, misses) of all lanes so far.
fn reads(pages: &[Arc<Pages>]) -> (u64, u64) {
    let sum = |count: fn(&Pages) -> &AtomicU64| {
        let counts = pages.iter().map(|pages| count(pages));
        counts.map(|count| count.load(Ordering::Relaxed)).sum()
    };
    (sum(|pages| &pages.hits), sum(|pages| &pages.misses))
}

fn eventually(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_micros(200));
    }
}

fn is_ready(pages: &Pages, start: u64) -> bool {
    let slot = pages.slots[pages.slot(start)].try_lock();
    slot.is_ok_and(|page| page.start == start)
}

/// The same song with and without workers.
struct Pair {
    plain: (Controller, RenderEngine),
    ahead: (Controller, RenderEngine),
    workers: Vec<Arc<Control>>,
}

impl Pair {
    fn new(threads: usize, song: impl Fn(usize) -> AudioGraph) -> Self {
        let workers = PlaybackWorkers::start(threads, PAGES).unwrap();
        Self {
            plain: create_playback_engine(song(0), None),
            workers: controls_of(&workers),
            ahead: create_playback_engine(song(1), Some(workers)),
        }
    }

    /// The pages of the lanes that play now.
    fn pages(&self) -> Vec<Arc<Pages>> {
        pages_of(self.ahead.1.graph())
    }

    fn replace_live(&mut self, song: impl Fn() -> AudioGraph, revision: u64) {
        for controller in [&mut self.plain.0, &mut self.ahead.0] {
            assert!(controller.replace_graph_live(song(), revision).is_ok());
        }
    }

    fn send(&mut self, command: EngineCommand) {
        for controller in [&mut self.plain.0, &mut self.ahead.0] {
            controller.immediate(command).unwrap();
        }
    }

    fn seek(&mut self, frame: u64, revision: u64) {
        for controller in [&mut self.plain.0, &mut self.ahead.0] {
            controller.seek_arrangement(frame, revision).unwrap();
        }
    }

    /// Stop or restart every worker, as a busy system would.
    fn hold(&self, hold: bool) {
        for worker in &self.workers {
            worker.held.store(false, Ordering::Release);
            worker.hold.store(hold, Ordering::Release);
            eventually("a worker never stopped", || {
                !hold || worker.held.load(Ordering::Acquire)
            });
        }
    }

    /// Have the workers read from `frame` on, and wait until they are done, so
    /// that nothing but these pages is ready.
    fn warm(&self, frame: u64) {
        for worker in &self.workers {
            worker.inbox().seek = Some(frame);
        }
        self.wait_for_pages(frame);
    }

    fn wait_for_pages(&self, frame: u64) {
        let start = frame - frame % PAGE as u64;
        let ahead = || (0..PAGES).map(|page| start + (page * PAGE) as u64);
        let lanes = self.pages();
        assert!(!lanes.is_empty());
        eventually("a page never came", || {
            lanes
                .iter()
                .all(|pages| ahead().all(|start| is_ready(pages, start)))
        });
    }

    fn counts(&self) -> (u64, u64) {
        reads(&self.pages())
    }

    /// One callback on each engine. They must agree on every bit.
    fn play(&mut self, frames: usize) -> Vec<f32> {
        let mut plain = vec![0.0_f32; frames * 2];
        let mut ahead = plain.clone();
        self.plain.1.process_interleaved(&mut plain, 2);
        assert_no_alloc(|| self.ahead.1.process_interleaved(&mut ahead, 2));
        let differs = plain
            .iter()
            .zip(&ahead)
            .position(|(a, b)| a.to_bits() != b.to_bits());
        let at = self.plain.1.project_frame();
        assert_eq!(differs, None, "sample of a {frames}-frame block to {at}");
        assert_eq!(at, self.ahead.1.project_frame());
        ahead
    }

    /// Callbacks of uneven lengths, `frames` in all.
    fn play_unevenly(&mut self, frames: usize) {
        let mut left = frames;
        for size in [128, 37, 300, 1, 64, 511].into_iter().cycle() {
            if left == 0 {
                break;
            }
            self.play(size.min(left));
            left -= size.min(left);
        }
    }
}

#[test]
fn ready_late_and_missing_pages_all_sound_the_same() {
    let mut pair = Pair::new(2, |_| song(5, 7, None));
    let lanes = pair.pages().len() as u64;
    assert_eq!(lanes, 5);

    // Ready pages are used, from the first block on.
    pair.warm(0);
    pair.send(EngineCommand::Play);
    assert!(pair.play(128).iter().any(|sample| *sample != 0.0));
    assert_eq!(pair.counts(), (lanes, 0));

    // Automation, while workers come and go as they like.
    for controller in [&mut pair.plain.0, &mut pair.ahead.0] {
        for (at_engine_frame, command) in [
            (
                173,
                EngineCommand::RampGain {
                    node: 1,
                    target_gain: 0.17,
                    duration_frames: 2_130,
                },
            ),
            (
                227,
                EngineCommand::RampPan {
                    node: 2,
                    target_pan: -0.65,
                    duration_frames: 3_110,
                },
            ),
            (4_001, EngineCommand::SetGain { node: 1, gain: 1.0 }),
        ] {
            controller
                .schedule(ScheduledCommand {
                    at_engine_frame,
                    command,
                })
                .unwrap();
        }
    }
    pair.play_unevenly(9_300);

    // Laps of a loop with a seam, first with workers, then with what they left.
    pair.send(EngineCommand::SetLoopCrossfade { frames: 51 });
    pair.send(EngineCommand::SetArrangementLoop {
        start: 1_203,
        end: 2_951,
        enabled: true,
    });
    pair.warm(2_800);
    pair.seek(2_801, 1);
    pair.play_unevenly(6_000);
    pair.hold(true);
    pair.play_unevenly(6_000);
    pair.send(EngineCommand::SetArrangementLoop {
        start: 1_203,
        end: 2_951,
        enabled: false,
    });

    // No worker runs: playback reads every clip itself after a jump.
    let (hits, misses) = pair.counts();
    pair.seek(16_384, 2);
    pair.play(128);
    assert_eq!(pair.counts(), (hits, misses + lanes));

    // A worker stopped halfway through a page still holds it. This thread
    // holds the page now, so a callback that waited for it would never return.
    pair.hold(false);
    pair.warm(24_576);
    pair.hold(true);
    let stuck = pair.pages().remove(0);
    let page = stuck.slots[stuck.slot(24_576)].lock().unwrap();
    let (hits, misses) = pair.counts();
    pair.seek(24_576, 3);
    pair.play(128);
    assert_eq!(pair.counts(), (hits + lanes - 1, misses + 1));
    // One that crashed there leaves the page unusable for good.
    drop(page);
    let crash = thread::spawn(move || {
        let _page = stuck.slots[stuck.slot(24_576)].lock();
        panic!("this test crashes a worker");
    });
    assert!(crash.join().is_err());
    pair.seek(24_576, 4);
    pair.play(128);
    assert_eq!(pair.counts(), (hits + 2 * (lanes - 1), misses + 2));

    // Stop, jump and start again.
    pair.send(EngineCommand::Stop);
    assert!(pair.play(61).iter().all(|sample| *sample == 0.0));
    pair.send(EngineCommand::Seek { project_frame: 63 });
    pair.send(EngineCommand::Play);
    pair.play_unevenly(2_000);
    pair.hold(false);
    pair.play_unevenly(9_000);
}

/// Copying a page must leave the lane as reading it would. Otherwise a later
/// jump, from a ready page or to one, skips clips that should sound.
#[test]
fn jumps_between_ready_and_missing_pages_find_every_clip() {
    let mut pair = Pair::new(1, |_| song(2, 7, None));
    pair.send(EngineCommand::Play);

    // Ready past the first three clips, then back to where they sound.
    pair.warm(8_192);
    pair.hold(true);
    pair.seek(8_192, 1);
    pair.play(128);
    assert_eq!(pair.counts(), (2, 0));
    pair.seek(2_000, 2);
    pair.play(48);
    assert_eq!(pair.counts(), (2, 2));

    // Read there, ready before them, then on past the last ready page.
    pair.hold(false);
    pair.warm(1_536);
    pair.hold(true);
    pair.seek(8_192, 3);
    pair.play(128);
    assert_eq!(pair.counts(), (2, 4));
    pair.seek(1_536, 4);
    pair.play(PAGES * PAGE);
    let (_, misses) = pair.counts();
    assert_eq!(misses, 4, "every page was ready");
    pair.play(1_024);
    assert_eq!(pair.counts().1, misses + 2 * 1_024 / 128);
}

#[test]
fn a_live_edit_never_plays_pages_of_the_old_clips() {
    let mut pair = Pair::new(1, |_| song(3, 7, None));
    pair.warm(8_192);
    pair.hold(true);
    pair.seek(8_192, 1);
    pair.send(EngineCommand::Play);
    pair.play(128);
    assert_eq!(pair.counts(), (3, 0));

    // Nothing about these tracks changed: they keep their pages.
    pair.replace_live(|| song(3, 7, None), 2);
    pair.play(128);
    assert_eq!(pair.counts(), (6, 0));

    // Other audio in the same places. The old pages for them are still there.
    pair.replace_live(|| song(3, 8, None), 3);
    pair.play_unevenly(1_000);
    assert_eq!(pair.counts().0, 0, "no worker has read the new clips");
    pair.hold(false);
    pair.warm(pair.plain.1.project_frame());
    let (_, misses) = pair.counts();
    pair.play(128);
    assert_eq!(pair.counts().1, misses, "a worker reads them now");
    pair.play_unevenly(6_000);
}

/// No callback has asked for these pages. Only the command can have told.
#[test]
fn a_seek_has_its_pages_ready_before_it_plays() {
    fn play_from(pair: &mut Pair, frame: u64) {
        pair.wait_for_pages(frame);
        pair.send(EngineCommand::Play);
        let (_, misses) = pair.counts();
        pair.play(4 * PAGE);
        assert_eq!(pair.counts().1, misses, "from {frame}");
        pair.send(EngineCommand::Stop);
        pair.play(64);
    }
    let mut pair = Pair::new(2, |_| song(3, 7, None));
    pair.seek(8_192, 1);
    play_from(&mut pair, 8_192);
    pair.send(EngineCommand::Seek {
        project_frame: 4_096,
    });
    play_from(&mut pair, 4_096);
    for controller in [&mut pair.plain.0, &mut pair.ahead.0] {
        assert!(controller.replace_graph(song(3, 8, None)).is_ok());
    }
    pair.seek(6_144, 2);
    pair.play(16);
    play_from(&mut pair, 6_144);
}

/// The app's cursor keeps a cushion between the clocks of two devices, the
/// default one keeps none. Read-ahead must not add to either.
#[test]
fn live_input_is_heard_as_soon_as_without_workers() {
    for clocked in [false, true] {
        let inputs = [(); 2].map(|()| Arc::new(RecordingMonitor::new()));
        let mut pair = Pair::new(1, |engine| {
            let monitor = Arc::clone(&inputs[engine]);
            let cursor = if clocked {
                monitor.clocked_cursor(128)
            } else {
                MonitorCursor::default()
            };
            song(2, 7, Some(Source::LiveInput { monitor, cursor }))
        });
        pair.warm(0);
        pair.send(EngineCommand::SetMonitoring(true));
        let mut first = None;
        for callback in 0..16 {
            if callback == 12 {
                assert!(first.is_some(), "heard while stopped, clocked: {clocked}");
                pair.send(EngineCommand::Play);
            }
            for frame in 0..128 {
                let value = if (callback, frame) == (4, 7) {
                    0.5
                } else {
                    0.0
                };
                for input in &inputs {
                    input.write(StereoFrame {
                        left: value,
                        right: value,
                    });
                }
            }
            // `play` compares every sample with the engine that has no workers.
            let heard = pair.play(128);
            let heard = heard.chunks(2).position(|frame| frame[0] != 0.0);
            first = first.or(heard.map(|frame| (callback, frame)));
        }
        if !clocked {
            assert_eq!(first, Some((4, 7)), "the frame it came in on");
        }
        assert!(pair.counts().0 > 0);
    }
}

/// Reads of any length from any position, each checked against the lane.
#[test]
fn a_page_holds_what_the_lane_plays_there() {
    let audio = noise(3, 20_000);
    let Source::ClipLane(mut lane) = busy_lane(1, &audio) else {
        unreachable!()
    };
    let workers = PlaybackWorkers::start(1, PAGES).unwrap();
    let mut graph = song(1, 3, None);
    workers.prepare(&mut graph);
    let pages = pages_of(&graph).remove(0);
    let mut state = 9_u32;
    let mut random = |below: u64| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        u64::from(state >> 8) % below
    };
    for _ in 0..200 {
        let position = random(42_000);
        let len = random(Pages::run_from(position).min(MAX_BLOCK as u64)) as usize + 1;
        let mut expected = [StereoFrame::ZERO; MAX_BLOCK];
        lane.render_outside_seam(position, &mut expected[..len]);
        let mut got = [StereoFrame::ZERO; MAX_BLOCK];
        // The first read asks for the page. Once there it stays while no other
        // read asks for a later one.
        eventually("the page never came", || pages.read(position, &mut []));
        assert!(pages.read(position, &mut got[..len]));
        assert_eq!(got, expected, "{len} frames from {position}");
    }
    // The last page ends where positions do.
    let mut end = [StereoFrame::ZERO; MAX_BLOCK];
    graph.nodes[0].source.render(u64::MAX - 9, RATE, &mut end);
    assert_eq!(end, [StereoFrame::ZERO; MAX_BLOCK]);
}

/// What a track does with its clips' audio is up to the callback either way.
#[test]
fn every_lane_held_in_memory_gets_pages() {
    let workers = PlaybackWorkers::start(1, PAGES).unwrap();
    let mut graph = song(3, 7, None);
    workers.prepare(&mut graph);
    assert_eq!(
        pages_of(&graph).len(),
        3,
        "with inserts, Session or neither"
    );

    // One stretched clip has a reader of its own, which no copy may move.
    let audio = noise(1, 4_000);
    let placement = LaneClipPlacement {
        start_frame: 2_000,
        end_frame: 4_000,
        source_offset_frames: 0,
        gain: 1.0,
        fade_in_frames: 0,
        fade_out_frames: 0,
        crossfade_frames: 0,
        crossfade_curve: CrossfadeCurve::EqualPower,
        play: ClipPlayback::NORMAL,
    };
    let beats = BeatsLaneClip::new(placement, Arc::clone(&audio), RATE, 1.0, None).unwrap();
    let mixed = Source::prepared_clip_lane(vec![
        LaneClipSource::Resident(clip(&audio, 0, 2_000)),
        LaneClipSource::Beats(Box::new(beats)),
    ]);
    let mut builder = GraphBuilder::new(RATE);
    for (id, lane) in [(1, mixed), (2, Source::clip_lane(Vec::new()))] {
        builder
            .add_node(NodeSpec::audio(id, lane))
            .route(id, MASTER, 1.0);
    }
    builder.add_node(NodeSpec::master(MASTER));
    let mut graph = builder.build().unwrap();
    workers.prepare(&mut graph);
    assert_eq!(pages_of(&graph).len(), 0);
}

/// An engine without room for a graph gives it back, for a new engine to play.
#[test]
fn another_engines_workers_take_a_returned_graph() {
    let mut graph = song(1, 7, None);
    let first = PlaybackWorkers::start(1, PAGES).unwrap();
    first.prepare(&mut graph);
    drop(first);
    let second = PlaybackWorkers::start(1, PAGES).unwrap();
    second.prepare(&mut graph);
    second.wake(Some(0));
    let pages = pages_of(&graph).remove(0);
    eventually("nobody reads for it", || is_ready(&pages, 0));
}

/// The suite runs with and without the variable, to cover both answers.
#[test]
fn only_the_variable_turns_it_on() {
    let on = std::env::var("RUSTY_EXPERIMENT_HYBRID")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .is_some_and(|count| count > 0);
    let (controller, engine) = create_engine(song(1, 7, None));
    assert_eq!(controller.reads_ahead(), on);
    assert_eq!(pages_of(engine.graph()).is_empty(), !on);
}

/// Only checked where this process may ask for real-time priority.
#[test]
fn a_real_time_thread_starts_no_workers() {
    let real_time = thread::spawn(|| {
        let thread = realtime::current_kernel_tid();
        !realtime::request_realtime_without_inheritance(thread, 1).is_realtime()
            || PlaybackWorkers::start(1, PAGES).is_none()
    });
    assert!(real_time.join().unwrap());
}

#[test]
fn a_worker_forgets_lanes_that_no_graph_plays() {
    let workers = PlaybackWorkers::start(1, PAGES).unwrap();
    let audio = noise(1, 2_000);
    let mut builder = GraphBuilder::new(RATE);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::clip_lane(vec![clip(&audio, 0, 2_000)]),
        ))
        .route(1, MASTER, 1.0)
        .add_node(NodeSpec::master(MASTER));
    let mut graph = builder.build().unwrap();
    workers.prepare(&mut graph);
    // Here, in the graph's clip and in the worker's copy.
    assert_eq!(Arc::strong_count(&audio), 3);
    drop(graph);
    eventually("the worker kept the audio", || {
        Arc::strong_count(&audio) == 1
    });
}
