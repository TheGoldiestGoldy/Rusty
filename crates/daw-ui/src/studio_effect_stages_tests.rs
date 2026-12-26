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

/// The extremes of every knob stay on the stage. A second switch position is
/// tried at both ends, because mono and sync hide the width and the rate.
#[test]
fn pictures_stay_inside_their_stage_at_every_extreme() {
    let ctx = eg_test_context();
    for kind in [
        BuiltinEffectKind::Bitcrusher,
        BuiltinEffectKind::Utility,
        BuiltinEffectKind::Chorus,
    ] {
        for (high, switched) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut effect = BuiltinEffect::new(kind);
            for info in daw_core::params::effect_param_infos(kind) {
                let end = if high { info.max } else { info.min };
                effect.set_param_value(info.index, end);
            }
            effect.utility.mono = switched;
            effect.utility.phase = if switched {
                UtilityPhase::Both
            } else {
                UtilityPhase::Normal
            };
            effect.beat.chorus.sync = if switched {
                LfoSync::L16
            } else {
                LfoSync::Free
            };
            let mut stage = Rect::NOTHING;
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                let width = effect_box_width(kind) - 2.0 * BOX_PAD - 1.0;
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_max_width(width);
                    stage = fx_stage(ui);
                    paint_fx_stage(ui, stage, &effect);
                });
            });
            let mut drawn = 0;
            for clipped in &output.shapes {
                if !stage.contains_rect(clipped.clip_rect) {
                    continue;
                }
                let part = clipped.shape.visual_bounding_rect();
                assert!(
                    stage.expand(1.0).contains_rect(part),
                    "{kind:?} high={high} switched={switched}: {part:?} leaves {stage:?}"
                );
                drawn += 1;
            }
            // The dot grid alone is 75 parts.
            assert!(drawn > 80, "{kind:?}: only {drawn} parts were checked");
        }
    }
}

/// The coarsest settings must still look different from each other: one bit
/// and two bits fill the same square, and a long hold must keep its steps.
#[test]
fn the_coarsest_bitcrusher_settings_show() {
    let ctx = eg_test_context();
    let lines = |bits: f32, hold: f32| {
        let mut effect = BuiltinEffect::new(BuiltinEffectKind::Bitcrusher);
        effect.beat.bits = bits;
        effect.beat.downsample = hold;
        let mut seams = 0;
        let mut heights = Vec::new();
        for clipped in drawing(&ctx, &effect).shapes {
            match clipped.shape {
                egui::Shape::LineSegment { stroke, .. } if stroke.color == EG_VOID => seams += 1,
                egui::Shape::Path(path) => {
                    let amber = egui::epaint::ColorMode::Solid(EG_AMBER);
                    if path.stroke.color == amber {
                        heights = path.points.iter().map(|point| point.y).collect();
                    }
                }
                _ => {}
            }
        }
        let low = heights.iter().copied().fold(f32::MIN, f32::max);
        let high = heights.iter().copied().fold(f32::MAX, f32::min);
        (seams, low - high)
    };
    let seams = [1.0, 2.0, 3.0].map(|bits| lines(bits, 1.0).0);
    assert_eq!(seams, [2, 4, 6]);
    for hold in [1.0, 25.0, 50.0] {
        let swing = lines(8.0, hold).1;
        assert!(swing > 20.0, "{hold}x is drawn with a swing of {swing}");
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
