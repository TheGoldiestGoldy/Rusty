// SPDX-License-Identifier: GPL-3.0-or-later
//! Project save and load benchmark.
//!
//! `cargo run --release -p daw-core --example project_bench`
//!
//! Saves and loads a song with 64 MIDI tracks, 16 clips on each and 128 notes
//! in each clip, in memory. No file is touched.

use std::time::Instant;

use daw_core::{
    Clip, ClipKind, MidiClip, MidiNote, MusicalTime, Project, Tempo, Track, TrackKind,
    load_project_bytes, project_to_json,
};

const TRACKS: u64 = 64;
const CLIPS: u64 = 16;
const NOTES: i64 = 128;

fn song() -> Project {
    let mut project = Project::new("Benchmark", Tempo::default());
    let length = NOTES * 240;
    for track_id in 1..=TRACKS {
        let mut track = Track::new(track_id, "Keys", TrackKind::Midi);
        for clip in 0..CLIPS {
            let notes = (0..NOTES)
                .map(|note| MidiNote {
                    expression: None,
                    step: Default::default(),
                    pitch: 36 + (note % 48) as u8,
                    start: MusicalTime::from_ticks(note * 240),
                    duration: MusicalTime::from_ticks(240),
                    velocity: 100,
                    muted: false,
                })
                .collect();
            track.clips.push(Clip {
                id: track_id * 1_000 + clip,
                start: MusicalTime::from_ticks(clip as i64 * length),
                duration: MusicalTime::from_ticks(length),
                kind: ClipKind::Midi(MidiClip::new(notes)),
                scale_override: None,
                groove: None,
                color: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
            });
        }
        project.tracks.push(track);
    }
    project
}

fn report(name: &str, started: Instant) {
    println!(
        "| {name} | {:.1} ms |",
        started.elapsed().as_secs_f64() * 1000.0
    );
}

fn main() {
    let project = song();
    let started = Instant::now();
    let bytes = project_to_json(&project, true).expect("the song saves");
    report("save a 131,072-note song", started);
    let started = Instant::now();
    let loaded = load_project_bytes(&bytes).expect("the song loads");
    report("load a 131,072-note song", started);
    assert_eq!(loaded.project.tracks.len(), TRACKS as usize);
}
