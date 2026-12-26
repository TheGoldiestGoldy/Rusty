// SPDX-License-Identifier: GPL-3.0-or-later
//! Write what six built-in effects do to a fixed signal, as JSON.
//!
//! The website plays sound through JavaScript ports of these effects.
//! `scripts/test-site-fx.mjs` renders the same signal through the ports and
//! compares. After changing one of the effects, refresh the reference:
//!
//! ```text
//! cargo run --locked -p daw-engine --example site_fx_reference -- scripts/fixtures/site-fx-reference.json
//! ```
use daw_core::params::EffectParam as P;
use daw_core::{BuiltinEffect, BuiltinEffectKind as Kind};
use daw_engine::beat_effects::RackTempo;
use daw_engine::effects::EffectRack;
use daw_engine::graph::StereoFrame;

const RATE: u32 = 48_000;
const FRAMES: usize = 24_000;
/// Every `STEP`th frame is compared.
const STEP: usize = 61;

/// Two tones in short bursts, different on each side. The test repeats this.
fn input(frame: usize) -> StereoFrame {
    let t = frame as f64 / f64::from(RATE);
    let burst = (-(t % 0.125) * 18.0).exp();
    let tone = |hz: f64| (std::f64::consts::TAU * hz * t).sin();
    StereoFrame {
        left: ((0.7 * tone(110.0) + 0.2 * tone(3100.0)) * burst) as f32,
        right: ((0.5 * tone(165.0) + 0.3 * tone(1900.0)) * burst) as f32,
    }
}

fn effect(kind: Kind, values: &[(u16, f32)]) -> BuiltinEffect {
    let mut effect = BuiltinEffect::new(kind);
    for &(param, value) in values {
        assert!(
            effect.set_param_value(param, value),
            "{kind:?} has no parameter {param}"
        );
    }
    effect
}

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("the path of the JSON file to write");
    let eq3 = effect(Kind::Eq3, &[(0, 6.0), (1, -5.0), (2, 9.0)]);
    let comp = effect(
        Kind::Compressor,
        &[
            (P::Threshold as u16, -30.0),
            (P::Ratio as u16, 6.0),
            (P::Attack as u16, 5.0),
            (P::Release as u16, 90.0),
        ],
    );
    let limiter = effect(
        Kind::Limiter,
        &[
            (P::LimiterGain as u16, 12.0),
            (P::Ceiling as u16, -4.0),
            (P::Release as u16, 80.0),
        ],
    );
    let bitcrush = effect(
        Kind::Bitcrusher,
        &[
            (P::Bits as u16, 5.0),
            (P::Downsample as u16, 3.5),
            (P::Wet as u16, 0.8),
        ],
    );
    let utility = effect(
        Kind::Utility,
        &[
            (P::UtilityGain as u16, -3.0),
            (P::UtilityPan as u16, 0.3),
            (P::UtilityWidth as u16, 1.6),
            (P::UtilityBassMono as u16, 140.0),
            (P::UtilityPhase as u16, 2.0),
            (P::UtilitySwap as u16, 1.0),
            (P::UtilityDc as u16, 1.0),
        ],
    );
    let chorus = |sync: f32| {
        effect(
            Kind::Chorus,
            &[
                (P::LfoSync as u16, sync),
                (P::LfoHz as u16, 1.7),
                (P::LfoDepth as u16, 0.8),
                (P::ChorusDelay as u16, 12.0),
                (P::ChorusSpread as u16, 0.9),
                (P::ChorusFeedback as u16, 0.4),
                (P::ChorusVoices as u16, 3.0),
                (P::ChorusEnsemble as u16, 1.0),
                (P::Wet as u16, 0.6),
            ],
        )
    };
    let tempo = RackTempo {
        bpm: 112.0,
        quarters_per_bar: 4.0,
    };
    let all = [&eq3, &comp, &limiter, &bitcrush, &utility, &chorus(0.0)].map(Clone::clone);
    let cases: [(&str, Vec<BuiltinEffect>); 8] = [
        ("eq3", vec![eq3]),
        ("comp", vec![comp]),
        ("limiter", vec![limiter]),
        ("bitcrush", vec![bitcrush]),
        ("utility", vec![utility]),
        ("chorus", vec![chorus(0.0)]),
        ("chorus synced", vec![chorus(3.0)]),
        ("all", all.to_vec()),
    ];
    let mut json = format!("{{\"rate\":{RATE},\"frames\":{FRAMES},\"step\":{STEP},\"cases\":{{\n");
    for (i, (name, specs)) in cases.iter().enumerate() {
        let mut rack = EffectRack::prepare_with_tempo(specs, RATE, tempo);
        let samples: Vec<String> = (0..FRAMES)
            .map(|frame| rack.process(input(frame)))
            .step_by(STEP)
            .map(|StereoFrame { left, right }| format!("{left:.6},{right:.6}"))
            .collect();
        let comma = if i + 1 < cases.len() { "," } else { "" };
        json += &format!("\"{name}\":[{}]{comma}\n", samples.join(","));
    }
    std::fs::write(path, json + "}}\n").expect("write the reference");
}
