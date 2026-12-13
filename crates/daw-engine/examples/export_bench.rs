// SPDX-License-Identifier: GPL-3.0-or-later
//! Export benchmark: a 5-minute, 40-track song rendered the old way (one
//! frame at a time through `AudioGraph::render_frame`, as export did before
//! maturity 2) and through `render_offline` (the playback engine's block
//! path, multi-core when cores are free). The output is discarded, so this
//! measures rendering, not disk speed.
//!
//! `cargo run --release -p daw-engine --example export_bench`

use std::time::Instant;

use daw_core::{BuiltinEffect, BuiltinEffectKind};
use daw_engine::{
    AudioGraph, GraphBuilder, LaneClip, NativeKind, NativeParamStore, NodeSpec, Source,
    StereoFrame, build_native_instrument, effects::EffectRack, render_offline,
};

const RATE: u32 = 48_000;
const SECONDS: usize = 10;
const EXPORT_SECONDS: u64 = 300;
const MASTER: u32 = 900_000;

/// Ten seconds of deterministic noise, shared by every clip.
fn clip_audio() -> std::sync::Arc<[StereoFrame]> {
    let mut seed = 0x1234_5678_u32;
    (0..RATE as usize * SECONDS)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let v = (seed >> 9) as f32 / (1 << 23) as f32 - 1.0;
            StereoFrame {
                left: v * 0.1,
                right: -v * 0.1,
            }
        })
        .collect()
}

fn mix_effects() -> EffectRack {
    EffectRack::prepare(
        &[
            BuiltinEffect::new(BuiltinEffectKind::Eq8),
            BuiltinEffect::new(BuiltinEffectKind::Compressor),
        ],
        RATE,
    )
}

/// Arrangement tracks as the app now compiles them: one node per track
/// playing `clips_per_track` back-to-back clips, the track's effects once.
fn track_lanes(builder: &mut GraphBuilder, tracks: u32, clips_per_track: u64, effects: bool) {
    let audio = clip_audio();
    let length = audio.len() as u64 / clips_per_track;
    for id in 1..=tracks {
        let clips = (0..clips_per_track)
            .map(|i| LaneClip {
                frames: audio.clone(),
                start_frame: i * length,
                end_frame: (i + 1) * length,
                source_offset_frames: i * length,
                gain: 1.0,
                fade_in_frames: 64,
                fade_out_frames: 64,
                play: daw_engine::ClipPlayback::NORMAL,
                crossfade_frames: 0,
                crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
            })
            .collect();
        let mut node = NodeSpec::audio(id, Source::clip_lane(clips));
        node.gain = 0.1;
        if effects {
            node.effects = mix_effects();
        }
        builder.add_node(node);
        builder.route(id, MASTER, 1.0);
    }
}

fn synths(builder: &mut GraphBuilder, first_id: u32, count: u32) {
    for id in first_id..first_id + count {
        let mut node = NodeSpec::midi(id);
        let store = NativeParamStore::new(&NativeKind::Poly.default_values());
        let mut instrument = build_native_instrument(NativeKind::Poly, RATE, store);
        for note in [48, 55, 60, 64] {
            instrument.note_on(note, 90);
        }
        node.source = Source::SoundFont { instrument };
        node.effects = mix_effects();
        node.gain = 0.1;
        builder.add_node(node);
        builder.route(id, MASTER, 1.0);
    }
}

fn master(builder: &mut GraphBuilder, reverb: bool) {
    let mut node = NodeSpec::master(MASTER);
    if reverb {
        node.effects =
            EffectRack::prepare(&[BuiltinEffect::new(BuiltinEffectKind::VocalReverb)], RATE);
    }
    builder.add_node(node);
}

/// 20 audio tracks and 20 synth tracks, EQ8 and compressor on each, master reverb.
fn song() -> AudioGraph {
    let mut builder = GraphBuilder::new(RATE);
    track_lanes(&mut builder, 20, 5, true);
    synths(&mut builder, 100, 20);
    master(&mut builder, true);
    builder.build().expect("bench graph")
}

fn main() {
    let frames = RATE as u64 * EXPORT_SECONDS;
    let mut graph = song();
    let started = Instant::now();
    let mut sink = 0.0_f32;
    for frame in 0..frames {
        let s = graph.render_frame(frame);
        sink += s.left + s.right;
    }
    let old = started.elapsed();
    let started = Instant::now();
    let peak = render_offline(song(), frames, &[], |chunk| {
        sink += chunk[0];
        Ok::<(), ()>(())
    })
    .expect("render");
    let new = started.elapsed();
    println!("5-minute 40-track song (checksum {sink:.3}, peak {peak:.3})");
    println!("  frame by frame (old export): {:.1} s", old.as_secs_f64());
    println!("  render_offline (new export): {:.1} s", new.as_secs_f64());
}
