// SPDX-License-Identifier: GPL-3.0-or-later
//! Engine stress harness: renders beat-making projects headless through
//! `RenderEngine::process_interleaved_at` (the audio callback's path) in
//! 128-frame callbacks at 48 kHz and reports each callback's time as a
//! percentage of its deadline (128 / 48000 s = 2.667 ms).
//!
//! ```text
//! cargo run --release -p daw-engine --example stress -- <scenario> [options]
//!   scenarios: beat big churn session automation big-automation profile all
//!   --seconds N        audio length (default: 300 beat/big/churn/automation, 120 session)
//!   --threads 0,1,3    render worker counts to run (default: RUSTIE_RENDER_THREADS
//!                      or the app's default for this machine)
//!   --no-graph-swaps / --no-seq-swaps / --no-live-midi   churn: leave one load out
//! ```
//!
//! Scenarios (see `tests/support/stress_scenes.rs` for the projects):
//! - `beat`: 16 tracks (4 DRUM RACK, 4 SAMPLER, 4 native synth, 4 audio
//!   loops), EQ8 + COMP everywhere, two reverbs, bass keyed from the kick.
//! - `big`: 128 tracks mixed like `beat` (the project maximum), followed by
//!   the per-node CPU table.
//! - `churn`: `beat` plus a live graph swap every 100 ms, a sequencer
//!   replacement every 250 ms and 200 live MIDI notes/s. Rendered in lockstep
//!   with an untouched copy; counts blocks whose output differs from it by
//!   more than -40 dBFS outside the 256-frame swap fades.
//! - `session`: 48 Session tracks whose clips all relaunch on every 1/16.
//! - `automation`: `beat` with 16 gain automation lanes ramping all the time.
//! - `big-automation`: `big` with 64 gain automation lanes.
//! - `profile`: only the per-node CPU table of `big`.
//!
//! No audio device is touched. Callback times on a shared or virtualised
//! machine include scheduler noise; compare runs on the same machine.

#[path = "../tests/support/stress_scenes.rs"]
mod scenes;

use std::time::Instant;

use daw_engine::{
    ArrangementSequencer, Controller, EngineCommand, RenderEngine, StereoFrame, TimedLiveMidi,
    create_engine, live_plugin::LiveMidiMessage, parallel::RenderPool, session::SessionLaunch,
    session::TrackLaunch,
};
use scenes::{Assets, BLOCK, LOOP_FRAMES, MASTER, RATE, SIXTEENTH};

const DEADLINE_NS: f64 = BLOCK as f64 * 1e9 / RATE as f64;

fn frame_ns(frame: u64) -> u64 {
    frame * 1_000_000_000 / u64::from(RATE)
}

fn rss_mib() -> f64 {
    std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| s.split_whitespace().nth(1)?.parse::<f64>().ok())
        .map_or(0.0, |pages| pages * 4096.0 / (1024.0 * 1024.0))
}

struct Options {
    seconds: Option<u64>,
    threads: Vec<usize>,
    graph_swaps: bool,
    seq_swaps: bool,
    live_midi: bool,
}

#[derive(Default)]
struct Stats {
    times_ns: Vec<u32>,
    peak: f32,
    finite: bool,
    notes: Vec<String>,
}

impl Stats {
    fn row(&mut self, scenario: &str, threads: usize, seconds: u64) {
        self.times_ns.sort_unstable();
        let n = self.times_ns.len().max(1);
        let pct = |q: f64| {
            let i = ((n as f64 * q) as usize).min(n - 1);
            f64::from(self.times_ns.get(i).copied().unwrap_or(0)) * 100.0 / DEADLINE_NS
        };
        let over = self
            .times_ns
            .iter()
            .filter(|&&t| f64::from(t) > DEADLINE_NS)
            .count();
        let mean = self.times_ns.iter().map(|&t| f64::from(t)).sum::<f64>() / n as f64;
        println!(
            "| {scenario} | {threads} | {seconds} s | {:.1}% | {:.1}% | {:.1}% | {:.1}% | {over} | {} |",
            mean * 100.0 / DEADLINE_NS,
            pct(0.5),
            pct(0.99),
            pct(1.0),
            if self.notes.is_empty() {
                "-".to_string()
            } else {
                self.notes.join("; ")
            }
        );
    }
}

/// Times one callback and folds its output into `stats`.
fn timed_callback(engine: &mut RenderEngine, out: &mut [f32], frame: u64, stats: &mut Stats) {
    let started = Instant::now();
    engine.process_interleaved_at(out, 2, frame_ns(frame));
    let took = started.elapsed().as_nanos();
    stats.times_ns.push(u32::try_from(took).unwrap_or(u32::MAX));
    for &sample in out.iter() {
        stats.finite &= sample.is_finite();
        stats.peak = stats.peak.max(sample.abs());
    }
}

fn start(graph: daw_engine::AudioGraph, threads: usize) -> (Controller, RenderEngine) {
    let (mut controller, mut engine) = create_engine(graph);
    engine.set_render_pool(RenderPool::start(threads, false));
    for command in scenes::start_commands() {
        controller.immediate(command).expect("queue has room");
    }
    (controller, engine)
}

fn steady(tracks: u32, automation: u32, threads: usize, seconds: u64, assets: &Assets) -> Stats {
    let schedule = scenes::beat_schedule(tracks, automation);
    let (_controller, mut engine) =
        start(scenes::beat_graph(tracks, assets, &schedule, 1), threads);
    let callbacks = seconds * u64::from(RATE) / BLOCK as u64;
    let mut stats = Stats {
        times_ns: Vec::with_capacity(callbacks as usize),
        finite: true,
        ..Stats::default()
    };
    let mut out = [0.0_f32; BLOCK * 2];
    for callback in 0..callbacks {
        timed_callback(&mut engine, &mut out, callback * BLOCK as u64, &mut stats);
    }
    stats
}

/// Block-wise comparison of a churned render against an untouched one.
#[derive(Default)]
struct Glitches {
    blocks: u64,
    /// Blocks differing by more than -40 dBFS outside the swap fades.
    differing: u64,
    /// Frames whose sample-to-sample step exceeds the reference's largest
    /// step in that block by more than 0.1 (an audible click).
    clicks: u64,
    largest_diff: f32,
}

fn churn(threads: usize, seconds: u64, options: &Options, assets: &Assets) -> Stats {
    const TRACKS: u32 = 16;
    let schedule = scenes::beat_schedule(TRACKS, 0);
    let (mut controller, mut engine) =
        start(scenes::beat_graph(TRACKS, assets, &schedule, 1), threads);
    // The reference renders single-threaded; output is identical either way.
    let (mut ref_controller, mut reference) =
        start(scenes::beat_graph(TRACKS, assets, &schedule, 1), 0);
    let live = controller.live_midi_sender();
    let ref_live = ref_controller.live_midi_sender();
    let targets = scenes::live_midi_targets(TRACKS);
    let callbacks = seconds * u64::from(RATE) / BLOCK as u64;
    let mut stats = Stats {
        times_ns: Vec::with_capacity(callbacks as usize),
        finite: true,
        ..Stats::default()
    };
    let rss_before = rss_mib();
    let mut out = [0.0_f32; BLOCK * 2];
    let mut ref_out = [0.0_f32; BLOCK * 2];
    let graph_every = u64::from(RATE) / 10;
    let seq_every = u64::from(RATE) / 4;
    let note_every = u64::from(RATE) / 200;
    let note_length = u64::from(RATE) * 120 / 1000;
    let (mut next_graph, mut next_seq, mut next_note) = (graph_every, seq_every, 0);
    let mut revision = 1;
    let mut notes_sent = 0_u64;
    let mut pending_offs: std::collections::VecDeque<(u64, u32, u8)> = Default::default();
    let mut fade_until = 0;
    let mut glitches = Glitches::default();
    let mut refused = 0;
    let mut swaps = 0;
    let mut seq_swaps = 0;
    let mut prev = (0.0_f32, 0.0_f32);
    let mut prev_ref = (0.0_f32, 0.0_f32);
    for callback in 0..callbacks {
        let frame = callback * BLOCK as u64;
        let end = frame + BLOCK as u64;
        if options.graph_swaps && frame >= next_graph {
            next_graph += graph_every;
            revision += 1;
            let graph = scenes::beat_graph(TRACKS, assets, &schedule, revision);
            match controller.replace_graph_live(graph, revision) {
                Ok(()) => {
                    swaps += 1;
                    fade_until = frame + 2 * BLOCK as u64;
                }
                Err(_) => refused += 1,
            }
        }
        if options.seq_swaps && frame >= next_seq {
            next_seq += seq_every;
            revision += 1;
            let sequencer = ArrangementSequencer::new(&schedule).with_revision(revision);
            match controller.replace_sequencer(sequencer) {
                Ok(()) => seq_swaps += 1,
                Err(_) => refused += 1,
            }
        }
        if options.live_midi {
            while next_note < end {
                let node = targets[(notes_sent as usize) % targets.len()];
                let pitch = 48 + (notes_sent % 24) as u8;
                for sender in [&live, &ref_live] {
                    sender.send(TimedLiveMidi {
                        time_ns: frame_ns(next_note),
                        node,
                        channel: 0,
                        message: LiveMidiMessage::NoteOn(pitch, 90),
                        generation: 0,
                        delivery_id: 0,
                    });
                }
                pending_offs.push_back((next_note + note_length, node, pitch));
                notes_sent += 1;
                next_note += note_every;
            }
            while let Some(&(at, node, pitch)) = pending_offs.front() {
                if at >= end {
                    break;
                }
                pending_offs.pop_front();
                for sender in [&live, &ref_live] {
                    sender.send(TimedLiveMidi {
                        time_ns: frame_ns(at),
                        node,
                        channel: 0,
                        message: LiveMidiMessage::NoteOff(pitch),
                        generation: 0,
                        delivery_id: 0,
                    });
                }
            }
        }
        timed_callback(&mut engine, &mut out, frame, &mut stats);
        reference.process_interleaved_at(&mut ref_out, 2, frame_ns(frame));
        controller.collect_retired();
        ref_controller.collect_retired();
        glitches.blocks += 1;
        let mut diff = 0.0_f32;
        let mut ref_step = 0.0_f32;
        let mut steps = [0.0_f32; BLOCK];
        for (i, (a, b)) in out.chunks(2).zip(ref_out.chunks(2)).enumerate() {
            diff = diff.max((a[0] - b[0]).abs()).max((a[1] - b[1]).abs());
            steps[i] = (a[0] - prev.0).abs().max((a[1] - prev.1).abs());
            ref_step = ref_step
                .max((b[0] - prev_ref.0).abs())
                .max((b[1] - prev_ref.1).abs());
            prev = (a[0], a[1]);
            prev_ref = (b[0], b[1]);
        }
        // The reference's own largest step bounds what is music, not a click.
        if callback > 0 {
            glitches.clicks += steps.iter().filter(|&&s| s > ref_step + 0.1).count() as u64;
        }
        if end > fade_until && diff > 0.01 {
            glitches.differing += 1;
            glitches.largest_diff = glitches.largest_diff.max(diff);
        }
    }
    let rss_after = rss_mib();
    stats.notes.push(format!(
        "{swaps} graph swaps, {seq_swaps} sequencer swaps, {notes_sent} live notes, {refused} refused"
    ));
    stats.notes.push(format!(
        "differing blocks {} / {} ({:.1}%), largest diff {:.1} dBFS, clicks {}",
        glitches.differing,
        glitches.blocks,
        glitches.differing as f64 * 100.0 / glitches.blocks.max(1) as f64,
        20.0 * glitches.largest_diff.max(1e-9).log10(),
        glitches.clicks
    ));
    stats.notes.push(format!(
        "RSS {rss_before:.0} -> {rss_after:.0} MiB, overflows {}",
        controller
            .telemetry()
            .queue_overflows
            .load(std::sync::atomic::Ordering::Relaxed)
    ));
    stats
}

fn session(threads: usize, seconds: u64, assets: &Assets) -> Stats {
    const TRACKS: u32 = daw_engine::session::SESSION_TRACKS as u32;
    let (mut controller, mut engine) = start(scenes::session_graph(TRACKS, assets), threads);
    let callbacks = seconds * u64::from(RATE) / BLOCK as u64;
    let mut stats = Stats {
        times_ns: Vec::with_capacity(callbacks as usize),
        finite: true,
        ..Stats::default()
    };
    let mut out = [0.0_f32; BLOCK * 2];
    let mut next_launch = 0;
    let mut launches = 0_u64;
    let mut refused = 0;
    for callback in 0..callbacks {
        let frame = callback * BLOCK as u64;
        if frame >= next_launch {
            next_launch += SIXTEENTH;
            let mut launch = SessionLaunch::new(daw_core::PPQ / 4);
            for (track, slot) in launch.tracks.iter_mut().enumerate() {
                let clip = (track as u64) * 2 + (launches + 1) % 2;
                *slot = TrackLaunch::Clip(clip);
            }
            match controller.launch_session(launch) {
                Ok(()) => launches += 1,
                Err(_) => refused += 1,
            }
        }
        timed_callback(&mut engine, &mut out, frame, &mut stats);
    }
    stats.notes.push(format!(
        "{launches} launches x {TRACKS} clips, {refused} refused"
    ));
    stats
}

/// Per-node render time of `big`, single-threaded, driving the graph and
/// its sequencer directly (the engine's command handling is not timed).
fn profile(seconds: u64, assets: &Assets) {
    const TRACKS: u32 = 128;
    let schedule = scenes::beat_schedule(TRACKS, 0);
    let mut graph = scenes::beat_graph(TRACKS, assets, &schedule, 1);
    let mut sequencer = ArrangementSequencer::new(&schedule);
    let ids: Vec<u32> = graph.node_ids().collect();
    let mut node_ns = vec![0_u64; ids.len()];
    let mut out = [StereoFrame::ZERO; BLOCK];
    let frames = seconds * u64::from(RATE);
    let mut frame = 0_u64;
    let mut project = 0_u64;
    let apply = |graph: &mut daw_engine::AudioGraph, command: EngineCommand| match command {
        EngineCommand::NoteOn {
            node,
            note,
            velocity,
        } => graph.note_on(node, note, velocity),
        EngineCommand::NoteOff { node, note } => graph.note_off(node, note),
        EngineCommand::SetGain { node, gain } => graph.set_gain(node, gain),
        EngineCommand::SetPan { node, pan } => graph.set_pan(node, pan),
        EngineCommand::AllNotesOff { node } => graph.all_notes_off(node),
        _ => {}
    };
    sequencer.chase(0, |action| {
        if let Some(command) = action.engine_command() {
            apply(&mut graph, command);
        }
    });
    let started = Instant::now();
    while frame < frames {
        sequencer.dispatch_until(project, |action| {
            if let Some(command) = action.engine_command() {
                apply(&mut graph, command);
            }
        });
        let next = sequencer
            .next_frame()
            .unwrap_or(LOOP_FRAMES)
            .min(LOOP_FRAMES);
        let len = (BLOCK as u64)
            .min(next.saturating_sub(project).max(1))
            .min(LOOP_FRAMES - project) as usize;
        graph.render_block_profiled(project, &mut out[..len], &mut node_ns);
        frame += len as u64;
        project += len as u64;
        if project >= LOOP_FRAMES {
            project = 0;
            sequencer.release_all(|command| apply(&mut graph, command));
            sequencer.chase(0, |action| {
                if let Some(command) = action.engine_command() {
                    apply(&mut graph, command);
                }
            });
        }
    }
    let wall = started.elapsed().as_secs_f64();
    let audio_ns = seconds as f64 * 1e9;
    let total: u64 = node_ns.iter().sum();
    println!();
    println!(
        "Per-node CPU of `big` ({TRACKS} tracks, {seconds} s, one thread): all nodes {:.1}% of one core (wall {:.1}%)",
        total as f64 * 100.0 / audio_ns,
        wall * 100.0 / seconds as f64
    );
    let mut by_role = std::collections::BTreeMap::<String, (u64, u32)>::new();
    let mut rows: Vec<(u32, u64)> = ids.iter().copied().zip(node_ns.iter().copied()).collect();
    for &(id, ns) in &rows {
        let label = describe(id);
        let entry = by_role.entry(label).or_default();
        entry.0 += ns;
        entry.1 += 1;
    }
    println!("| Node kind | Nodes | Sum % of one core | Mean per node |");
    println!("| --- | --- | --- | --- |");
    for (label, (ns, count)) in &by_role {
        println!(
            "| {label} | {count} | {:.2}% | {:.3}% |",
            *ns as f64 * 100.0 / audio_ns,
            *ns as f64 * 100.0 / audio_ns / f64::from(*count)
        );
    }
    rows.sort_by_key(|row| std::cmp::Reverse(row.1));
    println!("| Heaviest nodes | Kind | % of one core |");
    println!("| --- | --- | --- |");
    for (id, ns) in rows.iter().take(10) {
        println!(
            "| {id} | {} | {:.3}% |",
            describe(*id),
            *ns as f64 * 100.0 / audio_ns
        );
    }
}

fn describe(id: u32) -> String {
    match id {
        MASTER => "master".into(),
        scenes::VERB_A => "return: Vocal Reverb".into(),
        scenes::VERB_B => "return: Guitar Reverb".into(),
        _ => {
            let track = id - 1;
            let what = match scenes::role(track) {
                scenes::Role::Drums => "DRUM RACK".to_string(),
                scenes::Role::Sampler => "SAMPLER".to_string(),
                scenes::Role::Synth => format!(
                    "synth {}",
                    [
                        "JX-10 bass (keyed)",
                        "EPiano chords",
                        "DX-10 arp",
                        "Piano chords"
                    ][(track % 4) as usize]
                ),
                scenes::Role::Audio => "audio loop".to_string(),
            };
            format!("{what} + EQ8 + COMP")
        }
    }
}

fn parse() -> (Vec<String>, Options) {
    let mut scenarios = Vec::new();
    let mut options = Options {
        seconds: None,
        threads: vec![daw_engine::parallel::default_workers()],
        graph_swaps: true,
        seq_swaps: true,
        live_midi: true,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--seconds" => options.seconds = args.next().and_then(|v| v.parse().ok()),
            "--threads" => {
                options.threads = args
                    .next()
                    .unwrap_or_default()
                    .split(',')
                    .filter_map(|v| v.trim().parse().ok())
                    .collect();
            }
            "--no-graph-swaps" => options.graph_swaps = false,
            "--no-seq-swaps" => options.seq_swaps = false,
            "--no-live-midi" => options.live_midi = false,
            "all" => scenarios.extend(
                [
                    "beat",
                    "big",
                    "churn",
                    "session",
                    "automation",
                    "big-automation",
                ]
                .map(String::from),
            ),
            other => scenarios.push(other.to_string()),
        }
    }
    if scenarios.is_empty() {
        scenarios.push("beat".into());
    }
    (scenarios, options)
}

fn main() {
    let (scenarios, options) = parse();
    let assets = Assets::new();
    println!(
        "Deadline per callback: {:.3} ms ({BLOCK} frames at {RATE} Hz). Mean/p50/p99/max are % of it.",
        DEADLINE_NS / 1e6
    );
    println!("| Scenario | Threads | Audio | Mean | p50 | p99 | Max | Over 100% | Notes |");
    println!("| --- | --- | --- | --- | --- | --- | --- | --- | --- |");
    let mut profiles = Vec::new();
    for scenario in &scenarios {
        let default_seconds = if scenario == "session" { 120 } else { 300 };
        let seconds = options.seconds.unwrap_or(default_seconds);
        if scenario == "profile" {
            profiles.push(seconds.min(60));
            continue;
        }
        for &threads in &options.threads {
            let mut stats = match scenario.as_str() {
                "beat" => steady(16, 0, threads, seconds, &assets),
                "big" => steady(128, 0, threads, seconds, &assets),
                "automation" => steady(16, 16, threads, seconds, &assets),
                "big-automation" => steady(128, 64, threads, seconds, &assets),
                "churn" => churn(threads, seconds, &options, &assets),
                "session" => session(threads, seconds, &assets),
                other => {
                    eprintln!("unknown scenario {other}");
                    std::process::exit(2);
                }
            };
            if !stats.finite {
                stats.notes.push("NON-FINITE OUTPUT".into());
            }
            stats.notes.push(format!("peak {:.2}", stats.peak));
            stats.row(scenario, threads, seconds);
        }
        if scenario == "big" {
            profiles.push(seconds.min(60));
        }
    }
    for seconds in profiles {
        profile(seconds, &assets);
    }
}
