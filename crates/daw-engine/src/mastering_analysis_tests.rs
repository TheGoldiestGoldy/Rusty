// SPDX-License-Identifier: GPL-3.0-or-later
//! Tests for the offline mastering measurement pass.

use super::*;
use daw_core::mastering_assist::{MasterContext, SuggestionKind, analyse, match_trims_db};

const RATE: u32 = 48_000;

fn tones(seconds: f64, parts: &[(f64, f32)]) -> Vec<f32> {
    let frames = (seconds * f64::from(RATE)) as usize;
    let mut out = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let t = i as f64 / f64::from(RATE);
        let s: f32 = parts
            .iter()
            .map(|(f, a)| *a * (2.0 * std::f64::consts::PI * f * t).sin() as f32)
            .sum();
        out.push(s);
        out.push(s);
    }
    out
}

fn measure(samples: &[f32], cancel: &AtomicBool) -> Result<Measurements, Cancelled> {
    let frames = (samples.len() / 2) as u64;
    measure_blocks(
        samples.chunks(4096),
        RATE,
        frames,
        false,
        cancel,
        &mut |_| {},
    )
}

#[test]
fn adv_q39_engine_sibling_silence_is_never_tonal_evidence() {
    let silent = vec![0.0_f32; RATE as usize * 2 * 10];
    let m = measure(&silent, &AtomicBool::new(false)).expect("not cancelled");
    assert_eq!(m.integrated_lufs, None);
    assert_eq!(m.gated_windows, 0);
    assert_eq!(m.tonal_windows, 0);
    let proposal = analyse(&m, MasterContext::default());
    assert!(proposal.untouched_only());
    assert!(proposal.suggestions.is_empty());
}

#[test]
fn adv_q39_engine_sibling_cancel_mid_run_returns_no_result_and_retry_succeeds() {
    let mix = tones(12.0, &[(440.0, 0.3)]);
    let cancel = AtomicBool::new(false);
    let mut calls = 0_u32;
    let frames = (mix.len() / 2) as u64;
    let result = measure_blocks(mix.chunks(4096), RATE, frames, false, &cancel, &mut |_| {
        calls += 1;
        if calls == 3 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(result, Err(Cancelled));
    assert_eq!(calls, 3);
    cancel.store(false, Ordering::Relaxed);
    let first = measure(&mix, &cancel).expect("retry");
    let second = measure(&mix, &cancel).expect("repeat");
    assert_eq!(first, second);
    assert!(first.integrated_lufs.is_some());
    assert!((first.coverage() - 1.0).abs() < 1e-6);
}

#[test]
fn adv_q39_engine_sibling_gain_shifted_reference_matches_attenuation_only() {
    let mix = tones(12.0, &[(220.0, 0.25), (1_500.0, 0.1)]);
    let reference: Vec<f32> = mix.iter().map(|s| s * 0.5).collect();
    let cancel = AtomicBool::new(false);
    let a = measure(&mix, &cancel).expect("mix");
    let b = measure(&reference, &cancel).expect("reference");
    let (mix_trim, ref_trim) =
        match_trims_db(a.integrated_lufs.unwrap(), b.integrated_lufs.unwrap());
    assert_eq!(ref_trim, 0.0);
    assert!(mix_trim <= 0.0);
    assert!((mix_trim + 6.02).abs() < 0.02, "trim {mix_trim}");
    let matched = a.integrated_lufs.unwrap() + f64::from(mix_trim);
    assert!((matched - b.integrated_lufs.unwrap()).abs() < 0.2);
}

#[test]
fn adv_q39_engine_sibling_low_heavy_mix_gets_bounded_low_suggestion() {
    let heavy = tones(20.0, &[(60.0, 0.5), (1_000.0, 0.05)]);
    let balanced = tones(20.0, &[(60.0, 0.1), (1_000.0, 0.2), (6_000.0, 0.05)]);
    let cancel = AtomicBool::new(false);
    let h = measure(&heavy, &cancel).expect("heavy");
    let b = measure(&balanced, &cancel).expect("balanced");
    assert!(h.low_minus_mid_db > b.low_minus_mid_db);
    let proposal = analyse(&h, MasterContext::default());
    assert!(
        proposal
            .suggestions
            .iter()
            .any(|s| s.kind == SuggestionKind::LowExcess)
    );
    assert!(proposal.suggestions.len() <= 3);
    let other = analyse(&b, MasterContext::default());
    assert!(
        !other
            .suggestions
            .iter()
            .any(|s| s.kind == SuggestionKind::LowExcess)
    );
}

#[test]
fn adv_q39_engine_sibling_full_scale_square_flags_clipping() {
    let frames = RATE as usize * 6;
    let mut clipped = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let s = if (i / 120) % 2 == 0 { 1.0_f32 } else { -1.0 };
        clipped.push(s);
        clipped.push(s);
    }
    let m = measure(&clipped, &AtomicBool::new(false)).expect("clipped");
    assert!(m.clipped_runs > 0);
    assert!(m.sample_peak_dbfs >= -0.01);
}

#[test]
fn adv_q39_antiphase_tone_has_same_band_balance_as_in_phase() {
    let aligned = tones(4.0, &[(1_000.0, 0.4)]);
    let mut reversed = aligned.clone();
    for frame in reversed.chunks_exact_mut(2) {
        frame[1] = -frame[1];
    }
    let cancel = AtomicBool::new(false);
    let aligned = measure(&aligned, &cancel).unwrap();
    let reversed = measure(&reversed, &cancel).unwrap();
    assert!((aligned.high_minus_mid_db - reversed.high_minus_mid_db).abs() < 0.1);
    assert!(reversed.correlation < -0.99);
}

#[test]
fn adv_q39_hot_float_sine_is_not_flat_topped() {
    let samples = tones(4.0, &[(100.0, 1.4)]);
    let measured = measure(&samples, &AtomicBool::new(false)).unwrap();
    assert!(measured.sample_peak_dbfs > 0.0);
    assert_eq!(measured.clipped_runs, 0);
}

#[test]
fn adv_q39_offline_meter_isolates_candidate_from_existing_master_processors() {
    use crate::graph::{GraphBuilder, NodeSpec, Source};
    use daw_core::model::{BuiltinEffect, BuiltinEffectKind};
    let mut hot = BuiltinEffect::new(BuiltinEffectKind::Limiter);
    hot.uid = 42;
    hot.beat.limiter_gain_db = 24.0;
    let mut other = BuiltinEffect::new(BuiltinEffectKind::Eq3);
    other.uid = 43;
    let mut master = NodeSpec::master(9);
    master.effects = crate::effects::EffectRack::prepare(&[hot, other], RATE);
    let mut builder = GraphBuilder::new(RATE);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        ))
        .add_node(master)
        .route(1, 9, 1.0);
    let mut monitored = MeasurePass::new(RATE, 48_000, false);
    let mut unrelated = MeasurePass::new(RATE, 48_000, false);
    let mut interrupted = MeasurePass::new(RATE, 48_000, false);
    interrupted.monitor_candidate(vec![42]);
    let mut missing = MeasurePass::new(RATE, 48_000, false);
    missing.monitor_candidate(vec![999]);
    monitored.monitor_candidate(vec![42]);
    unrelated.monitor_candidate(vec![43]);
    crate::offline::render_offline_observed(
        builder.build().unwrap(),
        48_000,
        &[],
        false,
        |block, graph| {
            if monitored.frames() == 0 {
                assert!(missing.push_rendered(block, Some(graph)).is_err());
            }
            if interrupted.frames() / 12000
                != (interrupted.frames() + (block.len() / 2) as u64) / 12000
            {
                interrupted.push_rendered(&[0.0, 0.0], None)?;
            }
            interrupted.push_rendered(block, Some(graph))?;
            monitored.push_rendered(block, Some(graph))?;
            unrelated.push_rendered(block, Some(graph))
        },
    )
    .unwrap();
    assert!(monitored.finish().reduction_frames >= 19_200);
    assert_eq!(unrelated.finish().reduction_frames, 0);
    assert!((1..19_200).contains(&interrupted.finish().reduction_frames));
}

#[test]
fn adv_q39_preview_skips_a_silent_intro_and_uses_the_same_scan_clock() {
    let cancel = AtomicBool::new(false);
    let mut samples = vec![0.0; 8 * RATE as usize * 2];
    let music = tones(8.0, &[(440.0, 0.1)]);
    samples.extend_from_slice(&music);
    let scan = measure(&samples, &cancel).unwrap();
    assert_eq!(scan.audition_offset, 8 * u64::from(RATE));
    assert_eq!(measure(&music, &cancel).unwrap().audition_offset, 0);
    assert_eq!(
        measure(&samples, &cancel).unwrap().audition_offset,
        scan.audition_offset
    );
}

#[test]
fn adv_q39_offline_dynamics_report_attenuation_after_telemetry_reset() {
    use daw_core::{
        model::{BuiltinEffect, BuiltinEffectKind as Kind},
        params::EffectParam as P,
    };
    for (kind, hz, controls) in [
        (
            Kind::Compressor,
            440.0,
            [(P::Threshold, -30.0), (P::Ratio, 4.0)],
        ),
        (Kind::Glue, 440.0, [(P::Threshold, -30.0), (P::Ratio, 4.0)]),
        (
            Kind::DeEss,
            10_000.0,
            [(P::Threshold, -30.0), (P::DeEssRange, 10.0)],
        ),
        (
            Kind::Multiband,
            60.0,
            [(P::MbLowAbove, -22.0), (P::MbLowAboveRatio, 4.0)],
        ),
    ] {
        let mut effect = BuiltinEffect::new(kind);
        effect.uid = 42;
        for (param, value) in controls {
            effect.set_param_value(param as u16, value);
        }
        let mut rack = crate::effects::EffectRack::prepare(&[effect], RATE);
        assert_eq!(rack.current_reduction_db(42), Some(0.0));
        for n in 0..RATE {
            let x = 0.8 * (std::f32::consts::TAU * hz * n as f32 / RATE as f32).sin();
            rack.process(crate::graph::StereoFrame { left: x, right: x });
        }
        rack.take_gain_reduction_db();
        let db = rack.current_reduction_db(42).unwrap();
        assert!(db > 3.0, "{kind:?} measured {db} dB");
    }
}
