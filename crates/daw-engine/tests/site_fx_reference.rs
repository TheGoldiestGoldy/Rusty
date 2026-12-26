// SPDX-License-Identifier: GPL-3.0-or-later
//! What six built-in effects do to a fixed signal.
//!
//! The website plays sound through JavaScript ports of these effects.
//! `scripts/test-site-fx.mjs` compares the ports with the committed result in
//! `scripts/fixtures/site-fx-reference.json`, and this test compares that file
//! with the engine as it is now. If it fails, one of the six effects changed:
//! write the file again, then make `site/fx-worklet.js` match it.
//!
//! ```text
//! RUSTY_WRITE_SITE_FX=1 cargo test -p daw-engine --test site_fx_reference
//! ```
use daw_core::params::EffectParam as P;
use daw_core::{BuiltinEffect, BuiltinEffectKind as Kind};
use daw_engine::beat_effects::RackTempo;
use daw_engine::effects::EffectRack;
use daw_engine::graph::StereoFrame;
use std::path::Path;

const RATE: u32 = 48_000;
const FRAMES: usize = 24_000;
/// Every `STEP`th frame is compared.
const STEP: usize = 61;

/// Two tones in short bursts, different on each side. The test repeats this.
fn input(frame: usize, rate: u32) -> StereoFrame {
    let t = frame as f64 / f64::from(rate);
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

/// Each case's name and its samples, left and right in turn.
fn render() -> Vec<(&'static str, Vec<f32>)> {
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
    let all = [&eq3, &comp, &limiter, &bitcrush, &utility, &chorus(0.0)].map(Clone::clone);
    // Name, sample rate, quarter notes in a bar, devices. The JavaScript test
    // reads the rate and the 3/4 bar from the names.
    let cases: [(&str, u32, f32, Vec<BuiltinEffect>); 11] = [
        ("eq3", RATE, 4.0, vec![eq3]),
        ("comp", RATE, 4.0, vec![comp]),
        ("limiter", RATE, 4.0, vec![limiter]),
        ("bitcrush", RATE, 4.0, vec![bitcrush]),
        ("utility", RATE, 4.0, vec![utility]),
        ("chorus", RATE, 4.0, vec![chorus(0.0)]),
        ("chorus synced", RATE, 4.0, vec![chorus(3.0)]),
        ("chorus over a 3/4 bar", RATE, 3.0, vec![chorus(5.0)]),
        ("all", RATE, 4.0, all.to_vec()),
        ("all at 44100", 44_100, 4.0, all.to_vec()),
        ("all at 96000", 96_000, 4.0, all.to_vec()),
    ];
    cases
        .iter()
        .map(|(name, rate, quarters_per_bar, specs)| {
            let tempo = RackTempo {
                bpm: 112.0,
                quarters_per_bar: *quarters_per_bar,
            };
            let mut rack = EffectRack::prepare_with_tempo(specs, *rate, tempo);
            let samples = (0..FRAMES)
                .map(|frame| rack.process(input(frame, *rate)))
                .step_by(STEP)
                .flat_map(|StereoFrame { left, right }| [left, right])
                .collect();
            (*name, samples)
        })
        .collect()
}

fn json(cases: &[(&str, Vec<f32>)]) -> String {
    let mut json = format!("{{\"rate\":{RATE},\"frames\":{FRAMES},\"step\":{STEP},\"cases\":{{\n");
    for (i, (name, samples)) in cases.iter().enumerate() {
        let samples: Vec<String> = samples.iter().map(|v| format!("{v:.6}")).collect();
        let comma = if i + 1 < cases.len() { "," } else { "" };
        json += &format!("\"{name}\":[{}]{comma}\n", samples.join(","));
    }
    json + "}}\n"
}

#[test]
fn the_website_is_compared_with_the_engine_as_it_is_now() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/fixtures/site-fx-reference.json");
    let cases = render();
    if std::env::var_os("RUSTY_WRITE_SITE_FX").is_some() {
        std::fs::write(path, json(&cases)).expect("write the reference");
        return;
    }
    let text = std::fs::read_to_string(path).expect("read the reference");
    let committed: serde_json::Value = serde_json::from_str(&text).expect("parse the reference");
    // The JavaScript test reads these, so a wrong one would skip samples.
    for (key, value) in [("rate", RATE as usize), ("frames", FRAMES), ("step", STEP)] {
        assert_eq!(committed[key].as_u64(), Some(value as u64), "{key}");
    }
    assert_eq!(
        committed["cases"].as_object().map(|object| object.len()),
        Some(cases.len())
    );
    for (name, samples) in &cases {
        let want = committed["cases"][name]
            .as_array()
            .expect("a committed case");
        assert_eq!(want.len(), samples.len(), "{name}");
        for (i, (want, &got)) in want.iter().zip(samples).enumerate() {
            let want = want.as_f64().expect("a number") as f32;
            assert!(
                (want - got).abs() < 1e-4,
                "{name}: sample {i} is {got}, the website was checked against {want}. \
                 See the top of this file."
            );
        }
    }
}
