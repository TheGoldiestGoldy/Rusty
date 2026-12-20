// SPDX-License-Identifier: GPL-3.0-or-later
//! Measured behavior of the one-drop recipe chains on deterministic synthetic
//! stereo fixtures. These tests exercise the real built-in DSP, not just the
//! recipe parameter table.
use daw_core::mastering::{MasteringRecipe, apply_recipe_control, recipe_effects};
use daw_core::{BuiltinEffectKind, EffectParam as P};
use daw_engine::StereoFrame;
use daw_engine::effects::EffectRack;
use std::f32::consts::TAU;

const RATE: u32 = 48_000;

fn fixture(frames: usize, hot: bool) -> Vec<StereoFrame> {
    fixture_at(RATE, frames, hot)
}

fn fixture_at(rate: u32, frames: usize, hot: bool) -> Vec<StereoFrame> {
    let gain = if hot { 2.2 } else { 0.75 };
    (0..frames)
        .map(|n| {
            let t = n as f32 / rate as f32;
            let burst = 0.62 + 0.38 * (TAU * 1.7 * t).sin() * 0.5;
            let left = gain
                * burst
                * (0.30 * (TAU * 55.0 * t).sin()
                    + 0.18 * (TAU * 440.0 * t).sin()
                    + 0.11 * (TAU * 5200.0 * t).sin());
            let right = gain
                * burst
                * (0.27 * (TAU * 55.0 * t + 0.4).sin()
                    + 0.18 * (TAU * 444.0 * t + 1.0).sin()
                    + 0.10 * (TAU * 7000.0 * t + 0.3).sin());
            StereoFrame { left, right }
        })
        .collect()
}

fn render(effects: &[daw_core::BuiltinEffect], input: &[StereoFrame]) -> Vec<StereoFrame> {
    render_at(effects, input, RATE)
}

fn render_at(
    effects: &[daw_core::BuiltinEffect],
    input: &[StereoFrame],
    rate: u32,
) -> Vec<StereoFrame> {
    let mut rack = EffectRack::prepare(effects, rate);
    let mut output = Vec::with_capacity(input.len());
    for (n, &frame) in input.iter().enumerate() {
        // begin_block once per frame matches the frame path's coefficient
        // timing while still exercising the complete chain.
        if n == 0 {
            rack.begin_block_at(0);
        }
        rack.begin_block();
        output.push(rack.process(frame));
    }
    output
}

fn recipe_render(recipe: MasteringRecipe, input: &[StereoFrame]) -> Vec<StereoFrame> {
    render(&recipe_effects(recipe), input)
}

fn with_control(
    recipe: MasteringRecipe,
    control: usize,
    value: f32,
    input: &[StereoFrame],
) -> Vec<StereoFrame> {
    let mut effects = recipe_effects(recipe);
    assert!(apply_recipe_control(&mut effects, recipe, control, value));
    render(&effects, input)
}

fn rms(samples: &[StereoFrame]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples
        .iter()
        .map(|f| f64::from(f.left).powi(2) + f64::from(f.right).powi(2))
        .sum();
    (sum / (samples.len() * 2) as f64).sqrt()
}

fn difference_rms(a: &[StereoFrame], b: &[StereoFrame]) -> f64 {
    assert_eq!(a.len(), b.len());
    let sum: f64 = a
        .iter()
        .zip(b)
        .map(|(a, b)| f64::from(a.left - b.left).powi(2) + f64::from(a.right - b.right).powi(2))
        .sum();
    (sum / (a.len() * 2) as f64).sqrt()
}

fn dft_magnitude(signal: &[StereoFrame], hz: f32) -> f64 {
    let n = signal.len();
    let mut re = 0.0_f64;
    let mut im = 0.0_f64;
    for (index, frame) in signal.iter().enumerate() {
        let phase = f64::from(TAU) * f64::from(hz) * index as f64 / f64::from(RATE);
        let value = f64::from(frame.left) * 0.5 + f64::from(frame.right) * 0.5;
        re += value * phase.cos();
        im -= value * phase.sin();
    }
    (re * re + im * im).sqrt() / n as f64
}

#[test]
fn every_recipe_and_control_changes_real_processing() {
    // A louder, stereo-differentiated fixture makes every control audibly
    // active, including the Ceiling knobs of limiters.
    let input = fixture(24_000, true);
    let dry = &input;
    for recipe in MasteringRecipe::ALL {
        let rendered = recipe_render(recipe, dry);
        let change = difference_rms(&rendered, dry);
        if recipe == MasteringRecipe::StereoCheck {
            assert!(change < 1.0e-7, "StereoCheck starts unchanged: {change}");
        } else {
            assert!(
                change > 1.0e-5,
                "{} defaults do not change the sound: {change}",
                recipe.def().name
            );
        }
        for (control, def) in recipe.def().controls.iter().enumerate() {
            let min = with_control(recipe, control, def.min, dry);
            let max = with_control(recipe, control, def.max, dry);
            let changed = difference_rms(&min, &max);
            assert!(
                changed > 1.0e-5,
                "{} control {} does not change the rendered output: {changed}",
                recipe.def().name,
                def.label
            );
        }
    }
}

#[test]
fn every_limiter_recipe_respects_its_sample_ceiling_on_a_hot_mix() {
    let input = fixture(24_000, true);
    for recipe in MasteringRecipe::ALL
        .into_iter()
        .filter(|recipe| recipe.has_limiter())
    {
        let mut effects = recipe_effects(recipe);
        // Push the hardest permitted drive with the lowest ceiling.
        for (index, control) in recipe.def().controls.iter().enumerate() {
            let value = match control.label {
                "Drive" => control.max,
                "Ceiling" => control.min,
                _ => control.default,
            };
            assert!(apply_recipe_control(&mut effects, recipe, index, value));
        }
        let rendered = render(&effects, &input);
        let ceiling = 10_f32.powf(-6.0 / 20.0);
        let peak = rendered
            .iter()
            .map(|frame| frame.left.abs().max(frame.right.abs()))
            .fold(0.0_f32, f32::max);
        assert!(
            peak <= ceiling + 2.0e-4,
            "{} peak {peak} exceeds sample ceiling {ceiling}",
            recipe.def().name
        );
    }
}

#[test]
fn bass_control_keeps_its_multiband_splits_static_at_every_control_extreme() {
    let recipe = MasteringRecipe::BassControl;
    let effects = recipe_effects(recipe);
    let multiband = effects
        .iter()
        .find(|effect| effect.kind == BuiltinEffectKind::Multiband)
        .expect("fixed-split multiband module");
    assert_eq!(multiband.dynamics.mb_cross1, 200.0);
    assert_eq!(multiband.dynamics.mb_cross2, 2500.0);
    for (index, control) in recipe.def().controls.iter().enumerate() {
        for value in [control.min, control.default, control.max] {
            let mut probe = effects.clone();
            apply_recipe_control(&mut probe, recipe, index, value);
            let mb = probe
                .iter()
                .find(|effect| effect.kind == BuiltinEffectKind::Multiband)
                .unwrap();
            assert_eq!(
                mb.dynamics.mb_cross1, 200.0,
                "{} moved low split",
                control.label
            );
            assert_eq!(
                mb.dynamics.mb_cross2, 2500.0,
                "{} moved high split",
                control.label
            );
            // Mid and high bands stay neutral too.
            assert_eq!(mb.dynamics.mb_mid_above_ratio, 1.0);
            assert_eq!(mb.dynamics.mb_high_above_ratio, 1.0);
        }
    }
}

#[test]
fn stereo_check_width_zero_is_mono_and_bass_mono_folds_the_low_band() {
    let input = fixture(8_000, false);
    let mono = with_control(MasteringRecipe::StereoCheck, 0, 0.0, &input);
    for frame in &mono {
        assert!((frame.left - frame.right).abs() < 2.0e-5, "{frame:?}");
    }
    // Anti-phase low-frequency content becomes centred with Bass mono on.
    let low: Vec<StereoFrame> = (0..8_000)
        .map(|n| {
            let t = n as f32 / RATE as f32;
            let signal = 0.2 * (TAU * 80.0 * t).sin();
            StereoFrame {
                left: signal,
                right: -signal,
            }
        })
        .collect();
    let off = with_control(MasteringRecipe::StereoCheck, 1, 0.0, &low);
    let on = with_control(MasteringRecipe::StereoCheck, 1, 400.0, &low);
    let side_off = rms(&off
        .iter()
        .map(|f| StereoFrame {
            left: (f.left - f.right) * 0.5,
            right: 0.0,
        })
        .collect::<Vec<_>>());
    let side_on = rms(&on
        .iter()
        .map(|f| StereoFrame {
            left: (f.left - f.right) * 0.5,
            right: 0.0,
        })
        .collect::<Vec<_>>());
    assert!(side_off > 0.05, "fixture has side energy: {side_off}");
    assert!(
        side_on < side_off * 0.2,
        "bass mono folds lows: {side_on} vs {side_off}"
    );
}

#[test]
fn warm_finish_saturation_alias_measurement_is_recorded_in_the_assertion() {
    // At 48 kHz, the third and higher harmonics of 10 kHz fold into
    // these bins. Do not count 20 kHz: the second harmonic is in-band.
    let frames = 48_000;
    let input: Vec<StereoFrame> = (0..frames)
        .map(|n| {
            let value = 0.12 * (TAU * 10_000.0 * n as f32 / RATE as f32).sin();
            StereoFrame {
                left: value,
                right: value,
            }
        })
        .collect();
    let effects = recipe_effects(MasteringRecipe::WarmFinish);
    let rendered = render(&effects, &input);
    let settled = &rendered[4_800..];
    let fundamental = dft_magnitude(settled, 10_000.0);
    let aliases: f64 = [
        2_000.0, 6_000.0, 8_000.0, 12_000.0, 14_000.0, 18_000.0, 22_000.0,
    ]
    .into_iter()
    .map(|hz| dft_magnitude(settled, hz))
    .sum();
    let ratio_db = 20.0 * (aliases.max(1.0e-12) / fundamental.max(1.0e-12)).log10();
    eprintln!("Warm Finish alias sum ratio at default: {ratio_db:.1} dBc");
    assert!(fundamental > 0.01);
    for frame in rendered.iter().take(4800) {
        assert!(frame.left.is_finite() && frame.right.is_finite());
    }
    assert!(
        ratio_db < -45.0,
        "Warm Finish alias sum {ratio_db:.1} dBc is too high"
    );
    let mut hot = recipe_effects(MasteringRecipe::WarmFinish);
    let drive_index = MasteringRecipe::WarmFinish
        .def()
        .controls
        .iter()
        .position(|control| control.label == "Drive")
        .expect("Drive control");
    let drive_max = MasteringRecipe::WarmFinish.def().controls[drive_index].max;
    assert!(apply_recipe_control(
        &mut hot,
        MasteringRecipe::WarmFinish,
        drive_index,
        drive_max
    ));
    let hot_rendered = render(&hot, &input);
    let hot_settled = &hot_rendered[4_800..];
    let hot_fundamental = dft_magnitude(hot_settled, 10_000.0);
    let hot_aliases: f64 = [
        2_000.0, 6_000.0, 8_000.0, 12_000.0, 14_000.0, 18_000.0, 22_000.0,
    ]
    .into_iter()
    .map(|hz| dft_magnitude(hot_settled, hz))
    .sum();
    let hot_ratio_db = 20.0 * (hot_aliases.max(1.0e-12) / hot_fundamental.max(1.0e-12)).log10();
    eprintln!("Warm Finish alias sum ratio at maximum drive: {hot_ratio_db:.1} dBc");
    assert!(
        hot_ratio_db < -45.0,
        "Warm Finish maximum-drive alias sum {hot_ratio_db:.1} dBc is too high"
    );
}

#[test]
fn limiter_recipes_hold_their_sample_ceiling_at_44_1_48_88_2_and_96_khz() {
    let ceiling = 10_f32.powf(-6.0 / 20.0);
    for rate in [44_100, 48_000, 88_200, 96_000] {
        let input = fixture_at(rate, 6_000, true);
        for recipe in MasteringRecipe::ALL
            .into_iter()
            .filter(|recipe| recipe.has_limiter())
        {
            let mut effects = recipe_effects(recipe);
            for (index, control) in recipe.def().controls.iter().enumerate() {
                let value = match control.label {
                    "Drive" => control.max,
                    "Ceiling" => control.min,
                    _ => control.default,
                };
                apply_recipe_control(&mut effects, recipe, index, value);
            }
            let rendered = render_at(&effects, &input, rate);
            let peak = rendered
                .iter()
                .map(|frame| frame.left.abs().max(frame.right.abs()))
                .fold(0.0_f32, f32::max);
            assert!(
                peak <= ceiling + 5.0e-4,
                "{} at {rate} Hz peak {peak} exceeds {ceiling}",
                recipe.def().name
            );
        }
    }
}

#[test]
fn every_recipe_output_stays_finite_and_bounded_on_extreme_settings() {
    let input = fixture(8_000, true);
    for recipe in MasteringRecipe::ALL {
        for mode in 0..3 {
            let mut effects = recipe_effects(recipe);
            for (index, control) in recipe.def().controls.iter().enumerate() {
                let value = match mode {
                    0 => control.min,
                    1 => control.max,
                    _ => control.default,
                };
                apply_recipe_control(&mut effects, recipe, index, value);
            }
            let rendered = render(&effects, &input);
            assert!(
                rendered
                    .iter()
                    .all(|frame| frame.left.is_finite() && frame.right.is_finite()),
                "{} non-finite at mode {mode}",
                recipe.def().name
            );
            let peak = rendered
                .iter()
                .map(|f| f.left.abs().max(f.right.abs()))
                .fold(0.0_f32, f32::max);
            assert!(
                peak < 20.0,
                "{} unstable peak {peak} at mode {mode}",
                recipe.def().name
            );
        }
    }
    // Explicit type check that the EffectParam import is exercised.
    assert_eq!(P::Ceiling as u16, 38);
}
