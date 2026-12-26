// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use daw_core::{LfoSync, UtilityPhase};

fn drawing(ctx: &egui::Context, effect: &BuiltinEffect) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 200.0))),
        ..Default::default()
    };
    ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let stage = fx_stage(ui);
            paint_fx_stage(ui, stage, effect);
        });
    })
}

type Change = (&'static str, fn(&mut BuiltinEffect));

/// Every setting of these three effects must show in its picture.
#[test]
fn each_setting_changes_its_picture_and_a_picture_at_rest_sleeps() {
    let crusher: &[Change] = &[
        ("bits", |fx| fx.beat.bits = 3.0),
        ("clean bits", |fx| fx.beat.bits = 16.0),
        ("downsample", |fx| fx.beat.downsample = 12.0),
        ("wet", |fx| fx.wet = 0.4),
    ];
    let utility: &[Change] = &[
        ("gain", |fx| fx.utility.gain_db = -12.0),
        ("pan", |fx| fx.utility.pan = 0.5),
        ("width", |fx| fx.utility.width = 1.6),
        ("bass mono", |fx| fx.utility.bass_mono_hz = 120.0),
        ("mono", |fx| fx.utility.mono = true),
        ("swap", |fx| fx.utility.swap = true),
        ("dc filter", |fx| {
            fx.utility.dc_filter = !fx.utility.dc_filter;
        }),
        ("invert left", |fx| {
            fx.utility.phase = UtilityPhase::InvertLeft
        }),
        ("invert right", |fx| {
            fx.utility.phase = UtilityPhase::InvertRight;
        }),
        ("invert both", |fx| fx.utility.phase = UtilityPhase::Both),
    ];
    let chorus: &[Change] = &[
        ("sync", |fx| fx.beat.chorus.sync = LfoSync::L8),
        ("rate", |fx| fx.beat.chorus.rate_hz = 6.0),
        ("depth", |fx| fx.beat.chorus.depth = 0.9),
        ("delay", |fx| fx.beat.chorus.delay_ms = 28.0),
        ("spread", |fx| fx.beat.chorus.spread = 0.1),
        ("feedback", |fx| fx.beat.chorus.feedback = 0.6),
        ("negative feedback", |fx| fx.beat.chorus.feedback = -0.6),
        ("three voices", |fx| fx.beat.chorus.voices = 3),
        ("four voices", |fx| fx.beat.chorus.voices = 4),
        ("ensemble", |fx| fx.beat.chorus.ensemble = true),
        ("mix", |fx| fx.wet = 0.95),
    ];
    let ctx = eg_test_context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    for (kind, changes) in [
        (BuiltinEffectKind::Bitcrusher, crusher),
        (BuiltinEffectKind::Utility, utility),
        (BuiltinEffectKind::Chorus, chorus),
    ] {
        let start = BuiltinEffect::new(kind);
        for _ in 0..4 {
            drawing(&ctx, &start);
        }
        let output = drawing(&ctx, &start);
        let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert_eq!(delay, Duration::MAX, "{kind:?} repaints at rest");
        let mut seen = vec![("start", output.shapes)];
        let bypass: Change = ("bypass", |fx| fx.enabled = false);
        for &(name, change) in changes.iter().chain([&bypass]) {
            let mut effect = start.clone();
            change(&mut effect);
            let shapes = drawing(&ctx, &effect).shapes;
            for (other, drawn) in &seen {
                assert!(*drawn != shapes, "{kind:?}: {name} looks like {other}");
            }
            seen.push((name, shapes));
        }
    }
}

/// The extremes of every knob stay on the stage.
#[test]
fn pictures_stay_inside_their_stage_at_every_extreme() {
    let ctx = eg_test_context();
    for kind in [
        BuiltinEffectKind::Bitcrusher,
        BuiltinEffectKind::Utility,
        BuiltinEffectKind::Chorus,
    ] {
        for high in [false, true] {
            let mut effect = BuiltinEffect::new(kind);
            for info in daw_core::params::effect_param_infos(kind) {
                let end = if high { info.max } else { info.min };
                effect.set_param_value(info.index, end);
            }
            let mut stage = Rect::NOTHING;
            let input = egui::RawInput::default();
            let output = ctx.run(input, |ctx| {
                let width = effect_box_width(kind) - 2.0 * BOX_PAD - 1.0;
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_max_width(width);
                    stage = fx_stage(ui);
                    paint_fx_stage(ui, stage, &effect);
                });
            });
            for clipped in &output.shapes {
                if clipped.clip_rect.intersect(stage) != clipped.clip_rect {
                    continue;
                }
                let drawn = clipped.shape.visual_bounding_rect();
                assert!(
                    stage.expand(1.0).contains_rect(drawn),
                    "{kind:?} high={high}: {drawn:?} leaves {stage:?}"
                );
            }
        }
    }
}

#[test]
fn synced_choir_draws_note_cycles_per_whole_note_or_bar_cycles_per_four_bars() {
    let ctx = eg_test_context();
    let mut fx = BuiltinEffect::new(BuiltinEffectKind::Chorus);
    let mut seen = Vec::new();
    for (sync, cycles) in [
        (LfoSync::L16, 16),
        (LfoSync::L8, 8),
        (LfoSync::L4, 4),
        (LfoSync::L2, 2),
        (LfoSync::Bar, 4),
        (LfoSync::Bars2, 2),
        (LfoSync::Bars4, 1),
    ] {
        fx.beat.chorus.sync = sync;
        let shapes = drawing(&ctx, &fx).shapes;
        let wave = shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Path(path) if path.points.len() > 100 => Some(&path.points),
                _ => None,
            })
            .unwrap();
        let peaks = wave
            .windows(3)
            .filter(|p| p[0].y > p[1].y && p[1].y <= p[2].y)
            .count();
        assert_eq!(peaks, cycles, "{sync:?}");
        assert!((wave.first().unwrap().y - wave.last().unwrap().y).abs() < 0.001);
        assert!(!seen.contains(&shapes), "ambiguous subdivision {sync:?}");
        seen.push(shapes);
    }
}

#[test]
fn swapped_polarity_stays_visible_when_channels_fold_together() {
    let ctx = eg_test_context();
    let mut fx = BuiltinEffect::new(BuiltinEffectKind::Utility);
    for (mono, width) in [(true, 1.0), (false, 0.0)] {
        fx.utility.mono = mono;
        fx.utility.width = width;
        for phase in [UtilityPhase::InvertLeft, UtilityPhase::InvertRight] {
            fx.utility.phase = phase;
            fx.utility.swap = false;
            let before = drawing(&ctx, &fx).shapes;
            fx.utility.swap = true;
            assert!(before != drawing(&ctx, &fx).shapes, "mono={mono} {phase:?}");
        }
    }
}
