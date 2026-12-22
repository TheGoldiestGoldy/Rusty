// SPDX-License-Identifier: GPL-3.0-or-later
//! Five seconds of the stress harness's `churn` scenario (see
//! `examples/stress.rs`): a 16-track beat with a live graph swap every
//! 100 ms, a sequencer replacement every 250 ms and 200 live MIDI notes/s.
//! The callback must not panic or allocate, and its output must stay
//! finite and inside the master clamp.

#[path = "support/stress_scenes.rs"]
mod scenes;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_engine::{
    ArrangementSequencer, TimedLiveMidi, create_engine, live_plugin::LiveMidiMessage,
    parallel::RenderPool,
};
use scenes::{BLOCK, RATE};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

fn frame_ns(frame: u64) -> u64 {
    frame * 1_000_000_000 / u64::from(RATE)
}

fn churn(seconds: u64, workers: usize) {
    const TRACKS: u32 = 16;
    let assets = scenes::Assets::new();
    let schedule = scenes::beat_schedule(TRACKS, 4);
    let (mut controller, mut engine) =
        create_engine(scenes::beat_graph(TRACKS, &assets, &schedule, 1));
    engine.set_render_pool(RenderPool::start(workers, false));
    for command in scenes::start_commands() {
        controller.immediate(command).unwrap();
    }
    let live = controller.live_midi_sender();
    let targets = scenes::live_midi_targets(TRACKS);
    let rate = u64::from(RATE);
    let (mut next_graph, mut next_seq, mut next_note) = (rate / 10, rate / 4, 0);
    let mut revision = 1;
    let mut notes = 0_u64;
    let mut swaps = 0;
    let mut peak = 0.0_f32;
    let mut out = [0.0_f32; BLOCK * 2];
    for callback in 0..seconds * rate / BLOCK as u64 {
        let frame = callback * BLOCK as u64;
        let end = frame + BLOCK as u64;
        if frame >= next_graph {
            next_graph += rate / 10;
            revision += 1;
            let graph = scenes::beat_graph(TRACKS, &assets, &schedule, revision);
            swaps += u32::from(controller.replace_graph_live(graph, revision).is_ok());
        }
        if frame >= next_seq {
            next_seq += rate / 4;
            revision += 1;
            let sequencer = ArrangementSequencer::new(&schedule).with_revision(revision);
            let _ = controller.replace_sequencer(sequencer);
        }
        while next_note < end {
            let node = targets[notes as usize % targets.len()];
            let pitch = 48 + (notes % 24) as u8;
            for (at, message) in [
                (next_note, LiveMidiMessage::NoteOn(pitch, 90)),
                (next_note + rate / 10, LiveMidiMessage::NoteOff(pitch)),
            ] {
                live.send(TimedLiveMidi {
                    time_ns: frame_ns(at),
                    node,
                    channel: 0,
                    message,
                    generation: 0,
                    delivery_id: 0,
                });
            }
            notes += 1;
            next_note += rate / 200;
        }
        assert_no_alloc(|| engine.process_interleaved_at(&mut out, 2, frame_ns(frame)));
        controller.collect_retired();
        for sample in out {
            assert!(sample.is_finite(), "non-finite output at frame {frame}");
            peak = peak.max(sample.abs());
        }
    }
    assert!(peak <= 1.0, "peak {peak} escaped the master clamp");
    assert!(peak > 0.01, "the beat played");
    assert!(swaps >= seconds as u32 * 9, "graph swaps were adopted");
    assert_eq!(notes, seconds * 200);
}

#[test]
fn churn_for_five_seconds_neither_panics_nor_allocates() {
    churn(5, 0);
}

#[test]
fn churn_on_render_workers_neither_panics_nor_allocates() {
    churn(2, 1);
}

#[test]
fn session_clips_relaunching_on_every_sixteenth_do_not_allocate() {
    let assets = scenes::Assets::new();
    let tracks = daw_engine::session::SESSION_TRACKS as u32;
    let (mut controller, mut engine) = create_engine(scenes::session_graph(tracks, &assets));
    for command in scenes::start_commands() {
        controller.immediate(command).unwrap();
    }
    let mut out = [0.0_f32; BLOCK * 2];
    let mut launches = 0_u64;
    for callback in 0..u64::from(RATE) / BLOCK as u64 {
        let frame = callback * BLOCK as u64;
        if frame >= launches * scenes::SIXTEENTH {
            let mut launch = daw_engine::session::SessionLaunch::new(daw_core::PPQ / 4);
            for (track, slot) in launch.tracks.iter_mut().enumerate() {
                *slot =
                    daw_engine::session::TrackLaunch::Clip(track as u64 * 2 + (launches + 1) % 2);
            }
            controller.launch_session(launch).unwrap();
            launches += 1;
        }
        assert_no_alloc(|| engine.process_interleaved_at(&mut out, 2, frame_ns(frame)));
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
    }
    assert!(
        out.iter().any(|s| *s != 0.0),
        "clips play after relaunching"
    );
}
