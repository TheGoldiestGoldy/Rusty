// SPDX-License-Identifier: GPL-3.0-or-later
//! Deterministic synthetic renders for Flanger, Phaser and Auto Pan/Tremolo.
//! Set `RUSTY_360_RENDER_DIR` to keep the short WAV samples; otherwise the
//! test only checks them in memory. These are engineering samples, not owner
//! listening evidence.

use daw_core::{AutoPanMode, BuiltinEffect, BuiltinEffectKind, LfoSync, ModShape};
use daw_engine::StereoFrame;
use daw_engine::beat_effects::{RackTempo, flanger_reference_frames};
use daw_engine::effects::EffectRack;

const RATE: u32 = 48_000;
const FRAMES: usize = 57_600; // 1.2 s

fn synthetic_input(frames: usize) -> Vec<StereoFrame> {
    let fade = |n: usize| {
        let attack = (n as f32 / 480.0).clamp(0.0, 1.0);
        let release = ((frames - 1 - n) as f32 / 960.0).clamp(0.0, 1.0);
        attack.min(release)
    };
    (0..frames)
        .map(|n| {
            let t = n as f32 / RATE as f32;
            let left = 0.20 * (std::f32::consts::TAU * 220.0 * t).sin()
                + 0.11 * (std::f32::consts::TAU * 660.0 * t).sin()
                + 0.05 * (std::f32::consts::TAU * 1_320.0 * t).sin();
            let right = 0.18 * (std::f32::consts::TAU * 277.18 * t).sin()
                + 0.10 * (std::f32::consts::TAU * 554.37 * t).sin()
                + 0.05 * (std::f32::consts::TAU * 1_108.73 * t).sin();
            let gain = fade(n);
            StereoFrame {
                left: left * gain,
                right: right * gain,
            }
        })
        .collect()
}

fn flanger(through_zero: bool) -> BuiltinEffect {
    let mut effect = BuiltinEffect::new(BuiltinEffectKind::Flanger);
    effect.beat.flanger.sync = LfoSync::Free;
    effect.beat.flanger.rate_hz = 0.8;
    effect.beat.flanger.depth = 0.8;
    effect.beat.flanger.delay_ms = if through_zero { 8.0 } else { 4.5 };
    effect.beat.flanger.feedback = if through_zero { 0.5 } else { 0.65 };
    effect.beat.flanger.through_zero = through_zero;
    effect.wet = if through_zero { 0.55 } else { 0.6 };
    effect
}

fn phaser() -> BuiltinEffect {
    let mut effect = BuiltinEffect::new(BuiltinEffectKind::Phaser);
    effect.beat.phaser.stages = 8;
    effect.beat.phaser.sync = LfoSync::Free;
    effect.beat.phaser.rate_hz = 0.6;
    effect.beat.phaser.depth = 0.75;
    effect.beat.phaser.centre_hz = 1_200.0;
    effect.beat.phaser.feedback = 0.5;
    effect.beat.phaser.stereo_deg = 90.0;
    effect.wet = 0.5;
    effect
}

fn auto_pan(mode: AutoPanMode, shape: ModShape, rate_hz: f32) -> BuiltinEffect {
    let mut effect = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
    effect.beat.auto_pan.mode = mode;
    effect.beat.auto_pan.shape = shape;
    effect.beat.auto_pan.sync = LfoSync::Free;
    effect.beat.auto_pan.rate_hz = rate_hz;
    effect.beat.auto_pan.depth = 0.85;
    effect.beat.auto_pan.phase_deg = 0.0;
    effect
}

fn render(effects: &[BuiltinEffect], input: &[StereoFrame]) -> (Vec<StereoFrame>, usize) {
    let mut rack = EffectRack::prepare_with_tempo(effects, RATE, RackTempo::default());
    let latency = rack.latency_samples();
    let output = input
        .iter()
        .enumerate()
        .map(|(n, frame)| {
            if n % 256 == 0 {
                rack.begin_block_at(n as u64);
            }
            rack.process(*frame)
        })
        .collect();
    (output, latency)
}

fn write_wav(dir: &std::path::Path, name: &str, frames: &[StereoFrame]) {
    std::fs::create_dir_all(dir).unwrap();
    let mut writer = hound::WavWriter::create(
        dir.join(name),
        hound::WavSpec {
            channels: 2,
            sample_rate: RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for frame in frames {
        writer.write_sample(frame.left).unwrap();
        writer.write_sample(frame.right).unwrap();
    }
    writer.finalize().unwrap();
}

#[test]
fn deterministic_modulation_samples_and_latency_checks() {
    let input = synthetic_input(FRAMES);
    let output_dir = std::env::var_os("RUSTY_360_RENDER_DIR").map(std::path::PathBuf::from);

    let (dry, latency) = render(&[], &input);
    assert_eq!(latency, 0);
    assert_eq!(dry, input);
    if let Some(dir) = &output_dir {
        write_wav(dir, "01-dry-reference.wav", &dry);
    }

    // Zero mix is exact dry for the two wet effects, and zero depth is dry
    // for Auto Pan/Tremolo, with or without the through-zero latency.
    for (name, mut effect) in [
        ("flanger zero mix", flanger(false)),
        ("flanger through-zero zero mix", flanger(true)),
        ("phaser zero mix", phaser()),
    ] {
        effect.wet = 0.0;
        let (rendered, latency) = render(std::slice::from_ref(&effect), &input);
        let expected_latency =
            if effect.kind == BuiltinEffectKind::Flanger && effect.beat.flanger.through_zero {
                flanger_reference_frames(RATE)
            } else {
                0
            };
        assert_eq!(latency, expected_latency, "{name}");
        for (n, frame) in rendered.iter().enumerate() {
            let expected = if n >= latency {
                input[n - latency]
            } else {
                StereoFrame::default()
            };
            assert_eq!(*frame, expected, "{name} at frame {n}");
        }
    }
    for mode in AutoPanMode::ALL {
        let mut effect = auto_pan(mode, ModShape::Sine, 1.0);
        effect.beat.auto_pan.depth = 0.0;
        let (rendered, latency) = render(&[effect], &input);
        assert_eq!(latency, 0);
        assert_eq!(rendered, input, "{mode:?} depth zero");
    }

    let samples: Vec<(&str, Vec<BuiltinEffect>, usize)> = vec![
        ("02-flanger.wav", vec![flanger(false)], 0),
        (
            "03-flanger-through-zero.wav",
            vec![flanger(true)],
            flanger_reference_frames(RATE),
        ),
        ("04-phaser.wav", vec![phaser()], 0),
        (
            "05-auto-pan-sine.wav",
            vec![auto_pan(AutoPanMode::Pan, ModShape::Sine, 1.0)],
            0,
        ),
        (
            "06-tremolo-square.wav",
            vec![auto_pan(AutoPanMode::Tremolo, ModShape::Square, 4.0)],
            0,
        ),
        (
            "07-modulation-stack.wav",
            vec![
                flanger(false),
                phaser(),
                auto_pan(AutoPanMode::Pan, ModShape::Triangle, 0.5),
            ],
            0,
        ),
    ];
    for (name, effects, expected_latency) in samples {
        let (rendered, latency) = render(&effects, &input);
        assert_eq!(latency, expected_latency, "{name}");
        assert!(
            rendered
                .iter()
                .all(|frame| frame.left.is_finite() && frame.right.is_finite())
        );
        let peak = rendered.iter().fold(0.0_f32, |peak, frame| {
            peak.max(frame.left.abs()).max(frame.right.abs())
        });
        assert!(peak > 0.01 && peak < 4.0, "{name}: peak {peak}");
        assert_ne!(rendered, input, "{name} must change the dry signal");
        // Rendering twice is deterministic.
        assert_eq!(render(&effects, &input), (rendered.clone(), latency));
        if let Some(dir) = &output_dir {
            write_wav(dir, name, &rendered);
        }
    }
}

#[test]
fn flanger_live_graph_transition_preserves_history_and_latency_at_48_and_96_khz() {
    use daw_engine::{
        AudioGraph, EngineCommand, GraphBuilder, NodeSpec, Source, create_engine,
        engine::LIVE_SWAP_FADE_FRAMES,
    };

    fn graph(rate: u32, effect: &BuiltinEffect) -> AudioGraph {
        let mut builder = GraphBuilder::new(rate);
        let mut node = NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 220.0,
                phase: 0.0,
            },
        );
        node.effects = EffectRack::prepare_with_tempo(
            std::slice::from_ref(effect),
            rate,
            RackTempo::default(),
        );
        builder
            .add_node(node)
            .add_node(NodeSpec::master(9))
            .route(1, 9, 1.0);
        builder.build().unwrap()
    }

    fn render(graph: AudioGraph, blocks: usize) -> Vec<f32> {
        let (mut controller, mut engine) = create_engine(graph);
        controller.immediate(EngineCommand::Play).unwrap();
        let mut out = Vec::new();
        let mut buffer = [0.0_f32; 128 * 2];
        for _ in 0..blocks {
            engine.process_interleaved(&mut buffer, 2);
            out.extend(buffer.chunks_exact(2).map(|frame| frame[0]));
        }
        controller.collect_retired();
        out
    }

    const BLOCK: usize = 128;
    const PRE_BLOCKS: usize = 24;
    const POST_BLOCKS: usize = 96;

    for rate in [48_000, 96_000] {
        let mut normal = flanger(false);
        normal.beat.flanger.sync = LfoSync::Free;
        normal.beat.flanger.rate_hz = 0.8;
        normal.beat.flanger.depth = 0.6;
        normal.beat.flanger.delay_ms = 8.0;
        normal.beat.flanger.feedback = 0.0;
        normal.wet = 0.55;
        let mut through_zero = normal.clone();
        through_zero.beat.flanger.through_zero = true;

        for (old_effect, new_effect, expected_latency) in [
            (
                &normal,
                &through_zero,
                flanger_reference_frames(rate) as u64,
            ),
            (&through_zero, &normal, 0),
        ] {
            let old_graph = graph(rate, old_effect);
            let new_graph = graph(rate, new_effect);
            assert_eq!(
                new_graph.node_output_latency(9),
                Some(expected_latency),
                "declared latency at {rate}"
            );
            let mut pending_swap = Some(new_graph);
            let (mut controller, mut engine) = create_engine(old_graph);
            controller.immediate(EngineCommand::Play).unwrap();
            let mut actual = Vec::new();
            let mut buffer = [0.0_f32; BLOCK * 2];
            let mut swap = None;
            for block in 0..(PRE_BLOCKS + POST_BLOCKS) {
                if block == PRE_BLOCKS {
                    swap = Some(actual.len());
                    let next = pending_swap.take().expect("one live swap");
                    assert!(controller.replace_graph_live(next, 1).is_ok());
                }
                engine.process_interleaved(&mut buffer, 2);
                actual.extend(buffer.chunks_exact(2).map(|frame| frame[0]));
            }
            controller.collect_retired();
            let swap = swap.unwrap();
            let settled = swap + LIVE_SWAP_FADE_FRAMES as usize;
            let reference = render(graph(rate, new_effect), PRE_BLOCKS + POST_BLOCKS);

            let steady = (actual[swap - 2048..swap]
                .iter()
                .map(|sample| sample * sample)
                .sum::<f32>()
                / 2048.0)
                .sqrt();
            assert!(steady > 0.02, "{rate}: tone is audible before swap");
            let mut min_rms = f32::INFINITY;
            for start in (swap..settled).step_by(32) {
                let end = (start + 64).min(actual.len());
                let rms = (actual[start..end]
                    .iter()
                    .map(|sample| sample * sample)
                    .sum::<f32>()
                    / (end - start) as f32)
                    .sqrt();
                min_rms = min_rms.min(rms);
            }
            assert!(
                min_rms > steady * 0.35,
                "live swap at {rate} dropped the signal: min rms {min_rms}, steady {steady}"
            );
            let max_step = actual[swap - 256..settled + 256]
                .windows(2)
                .map(|pair| (pair[1] - pair[0]).abs())
                .fold(0.0_f32, f32::max);
            assert!(
                max_step < 0.05,
                "live swap at {rate} clicked: step {max_step}"
            );
            let diff = actual[settled..]
                .iter()
                .zip(&reference[settled..])
                .map(|(a, b)| (a - b).abs())
                .fold(0.0_f32, f32::max);
            assert!(
                diff < 1e-5,
                "live swap at {rate} lost compatible history: max diff {diff}"
            );
        }
    }
}

/// Opt-in release timing probe for the PR's per-instance CPU table:
/// `cargo test -p daw-engine --release --test modulation_renders -- --ignored --nocapture`
#[test]
#[ignore = "opt-in per-instance release timing probe"]
fn modulation_instance_cost() {
    use std::hint::black_box;
    use std::time::Instant;
    let mut heavy_phaser = phaser();
    heavy_phaser.beat.phaser.stages = 12;
    let mut default_phaser = BuiltinEffect::new(BuiltinEffectKind::Phaser);
    default_phaser.wet = 0.5;
    let mut heavy_flanger = flanger(false);
    heavy_flanger.beat.flanger.feedback = 0.95;
    let variants = [
        ("flanger normal", flanger(false)),
        ("flanger through-zero", flanger(true)),
        ("flanger high feedback", heavy_flanger),
        ("phaser 4-stage", default_phaser),
        ("phaser 12-stage", heavy_phaser),
        (
            "auto pan sine",
            auto_pan(AutoPanMode::Pan, ModShape::Sine, 1.0),
        ),
        (
            "auto pan square tremolo",
            auto_pan(AutoPanMode::Tremolo, ModShape::Square, 4.0),
        ),
    ];
    let input: Vec<StereoFrame> = (0..RATE as usize)
        .map(|n| {
            let x = (n as f32 * 0.05).sin() * 0.2;
            StereoFrame { left: x, right: -x }
        })
        .collect();
    for (name, effect) in variants {
        let mut samples = [0.0_f64; 5];
        for sample in &mut samples {
            let mut rack = EffectRack::prepare(std::slice::from_ref(&effect), RATE);
            let start = Instant::now();
            let mut checksum = 0.0_f32;
            for frame in &input {
                let y = rack.process(*frame);
                checksum += y.left + y.right;
            }
            black_box(checksum);
            *sample = start.elapsed().as_nanos() as f64 / input.len() as f64;
        }
        samples.sort_by(f64::total_cmp);
        eprintln!(
            "MODULATION_COST rate={RATE} instance={name} median_ns_per_frame={:.1} pct_of_128frame_2.667ms_deadline={:.2}",
            samples[2],
            100.0 * samples[2] * 128.0 / (128.0 / RATE as f64 * 1e9),
        );
    }
}
