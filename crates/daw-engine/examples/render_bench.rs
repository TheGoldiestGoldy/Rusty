// SPDX-License-Identifier: GPL-3.0-or-later
//! Engine render benchmark shared by the maturity agents.
//!
//! `cargo run --release -p daw-engine --example render_bench`
//!
//! Renders 10 s of each scenario in 128-frame callbacks through
//! `RenderEngine::process_interleaved` (the same path the audio callback
//! uses) and prints the time as a percentage of one core: 100% means the
//! render took as long as the audio lasts. No audio device is touched.
//! `RUSTIE_BENCH_THREADS=N` adds N render worker threads (multi-core).

use std::time::{Duration, Instant};

use daw_core::{BuiltinEffect, BuiltinEffectKind};
use daw_engine::{
    EngineCommand, GraphBuilder, LaneClip, NativeKind, NativeParamStore, NodeSpec, Source,
    StereoFrame, build_native_instrument, create_engine, effects::EffectRack,
};

const RATE: u32 = 48_000;
const SECONDS: usize = 10;
const BLOCK: usize = 128;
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

enum Outcome {
    Rendered(Duration),
    Refused(String),
}

fn run(build: impl FnOnce(&mut GraphBuilder)) -> Outcome {
    let mut builder = GraphBuilder::new(RATE);
    build(&mut builder);
    let graph = match builder.build() {
        Ok(graph) => graph,
        Err(error) => return Outcome::Refused(format!("{error:?}")),
    };
    let (mut controller, mut engine) = create_engine(graph);
    let workers = std::env::var("RUSTIE_BENCH_THREADS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    engine.set_render_pool(daw_engine::parallel::RenderPool::start(workers, false));
    controller.immediate(EngineCommand::Play).unwrap();
    let mut block = vec![0.0_f32; BLOCK * 2];
    // Warm up caches and lazily sized state.
    for _ in 0..64 {
        engine.process_interleaved(&mut block, 2);
    }
    let blocks = RATE as usize * SECONDS / BLOCK;
    let started = Instant::now();
    for _ in 0..blocks {
        engine.process_interleaved(&mut block, 2);
    }
    std::hint::black_box(&block);
    Outcome::Rendered(started.elapsed())
}

fn audio_clips(builder: &mut GraphBuilder, count: u32, effects: bool) {
    let audio = clip_audio();
    for id in 1..=count {
        let mut node = NodeSpec::audio(
            id,
            Source::Samples {
                frames: audio.clone(),
                start_frame: 0,
            },
        );
        node.gain = 0.1;
        if effects {
            node.effects = mix_effects();
        }
        builder.add_node(node);
        builder.route(id, MASTER, 1.0);
    }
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
                crossfade_frames: 0,
                crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
                play: daw_engine::ClipPlayback::NORMAL,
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

/// Loaded multisamplers with no notes.
fn idle_multisamplers(builder: &mut GraphBuilder, count: u32) {
    use daw_engine::multisample::{
        MultiSampleSet, MultiSamplerInstrument, MultiSamplerShared, ZoneSample,
    };
    let region = daw_core::sfz::parse_sfz("<region> sample=a.wav key=60", &mut |_| None)
        .expect("valid SFZ")
        .regions
        .remove(0);
    let sample = ZoneSample {
        path: "a.wav".into(),
        data: vec![8_000; 4_800].into(),
        channels: 1,
        rate: RATE,
        frames: 4_800,
        file_loop: None,
    };
    let set = std::sync::Arc::new(MultiSampleSet::from_parts(
        "bench",
        vec![(region, 0)],
        vec![sample],
    ));
    for id in 1..=count {
        let mut node = NodeSpec::midi(id);
        node.source = Source::SoundFont {
            instrument: Box::new(MultiSamplerInstrument::new(
                RATE,
                std::sync::Arc::clone(&set),
                MultiSamplerShared::new(&Default::default()),
            )),
        };
        builder.add_node(node);
        builder.route(id, MASTER, 1.0);
    }
}

fn idle_samplers(builder: &mut GraphBuilder, count: u32) {
    use daw_engine::{SamplerInstrument, SamplerParams, SamplerShared};
    let audio = clip_audio();
    for id in 1..=count {
        let mut node = NodeSpec::midi(id);
        node.source = Source::SoundFont {
            instrument: Box::new(SamplerInstrument::new(
                RATE,
                Some(audio.clone()),
                SamplerShared::new(SamplerParams::default()),
            )),
        };
        builder.add_node(node);
        builder.route(id, MASTER, 1.0);
    }
}

fn silent_tracks(builder: &mut GraphBuilder, count: u32) {
    for id in 1..=count {
        let mut node = NodeSpec::audio(id, Source::clip_lane(Vec::new()));
        node.effects = mix_effects();
        builder.add_node(node);
        builder.route(id, MASTER, 1.0);
        for bus in 0..6 {
            builder.route(id, 800_000 + bus, 0.0);
        }
    }
    for bus in 0..6 {
        let mut node = NodeSpec::returns(800_000 + bus);
        node.effects =
            EffectRack::prepare(&[BuiltinEffect::new(BuiltinEffectKind::VocalReverb)], RATE);
        builder.add_node(node);
        builder.route(800_000 + bus, MASTER, 1.0);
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

/// Adds one scenario's nodes to the builder.
type Scenario = Box<dyn FnOnce(&mut GraphBuilder)>;

fn main() {
    let scenarios: Vec<(&str, Scenario)> = vec![
        (
            "80 audio clips, no effects",
            Box::new(|b| {
                audio_clips(b, 80, false);
                master(b, false);
            }),
        ),
        (
            "80 clips with EQ8 + compressor each",
            Box::new(|b| {
                audio_clips(b, 80, true);
                master(b, false);
            }),
        ),
        (
            "126-node mix (90 clips, 35 SYN-1 with EQ8 + comp, master reverb)",
            Box::new(|b| {
                audio_clips(b, 90, false);
                synths(b, 1_000, 35);
                master(b, true);
            }),
        ),
        (
            "Old layout: 80 tracks x 5 clips = 400 clip nodes",
            Box::new(|b| {
                audio_clips(b, 400, false);
                master(b, false);
            }),
        ),
        (
            "Old layout: 400 clip nodes, each with its track's EQ8 + comp",
            Box::new(|b| {
                audio_clips(b, 400, true);
                master(b, false);
            }),
        ),
        (
            "Track nodes: 80 tracks x 5 clips, no effects",
            Box::new(|b| {
                track_lanes(b, 80, 5, false);
                master(b, false);
            }),
        ),
        (
            "Track nodes: 80 tracks x 5 clips, EQ8 + comp per track",
            Box::new(|b| {
                track_lanes(b, 80, 5, true);
                master(b, false);
            }),
        ),
        (
            "Small: 4 tracks x 5 clips, EQ8 + comp per track",
            Box::new(|b| {
                track_lanes(b, 4, 5, true);
                master(b, false);
            }),
        ),
        (
            "Track nodes: 48 tracks x 85 clips (4,080 clips), EQ8 + comp per track",
            Box::new(|b| {
                track_lanes(b, 48, 85, true);
                master(b, false);
            }),
        ),
        (
            "Idle: 32 MULTI-SAMPLER tracks",
            Box::new(|b| {
                idle_multisamplers(b, 32);
                master(b, false);
            }),
        ),
        (
            "Idle: 32 SAMPLER tracks",
            Box::new(|b| {
                idle_samplers(b, 32);
                master(b, false);
            }),
        ),
        (
            "Silent: 80 tracks with EQ8 + comp, six sends at zero, six reverbs",
            Box::new(|b| {
                silent_tracks(b, 80);
                master(b, false);
            }),
        ),
    ];
    println!("| Scenario | Render time for {SECONDS} s | % of one core |");
    println!("| --- | --- | --- |");
    for (name, build) in scenarios {
        match run(build) {
            Outcome::Rendered(took) => println!(
                "| {name} | {:.0} ms | {:.1}% |",
                took.as_secs_f64() * 1000.0,
                took.as_secs_f64() * 100.0 / SECONDS as f64
            ),
            Outcome::Refused(reason) => println!("| {name} | refused: {reason} | - |"),
        }
    }
}
