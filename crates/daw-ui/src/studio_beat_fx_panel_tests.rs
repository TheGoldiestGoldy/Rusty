// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn every_beat_device_is_in_the_library_and_draws_its_panel() {
    for kind in [
        BuiltinEffectKind::Delay,
        BuiltinEffectKind::Filter,
        BuiltinEffectKind::Saturator,
        BuiltinEffectKind::Limiter,
        BuiltinEffectKind::Bitcrusher,
        BuiltinEffectKind::Chorus,
        BuiltinEffectKind::Flanger,
        BuiltinEffectKind::Phaser,
        BuiltinEffectKind::AutoPan,
    ] {
        assert!(
            BUILTIN_EFFECTS.contains(&kind),
            "{kind:?} missing from the Library"
        );
        assert!(!effect_description(kind).is_empty());
        let mut studio = Studio::with_sample_rate(48_000);
        let id = studio.project.tracks[0].id;
        studio.selected_track = Some(id);
        studio.add_builtin_effect(kind);
        let track = studio.project.tracks.iter().find(|t| t.id == id).unwrap();
        assert_eq!(track.effects.last().unwrap().kind, kind);
        let mut effect = BuiltinEffect::new(kind);
        let before = effect.clone();
        let ctx = eg_test_context();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(!draw_beat_fx(ui, &mut effect, 1, 0, 3.0, 48_000));
            });
        });
        assert_eq!(effect, before, "drawing alone changes nothing");
    }
}

fn panel_frame(
    ctx: &egui::Context,
    effect: &mut BuiltinEffect,
    events: Vec<egui::Event>,
) -> (egui::FullOutput, bool) {
    let mut changed = false;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                changed = draw_beat_fx(ui, effect, 1, 0, 0.0, 48_000);
            });
        },
    );
    (output, changed)
}

fn text_center(output: &egui::FullOutput, label: &str) -> Pos2 {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing panel text {label:?}"))
}

fn has_text(output: &egui::FullOutput, label: &str) -> bool {
    output.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::epaint::Shape::Text(text) if text.galley.text() == label)
        })
}

fn frame_at(
    ctx: &egui::Context,
    effect: &mut BuiltinEffect,
    time: f64,
    events: Vec<egui::Event>,
    animation_time: f32,
) -> (egui::FullOutput, bool) {
    song_frame_at(ctx, effect, time, events, animation_time, false)
}

/// `live`: the song plays, or a meter still moves.
fn song_frame_at(
    ctx: &egui::Context,
    effect: &mut BuiltinEffect,
    time: f64,
    events: Vec<egui::Event>,
    animation_time: f32,
    live: bool,
) -> (egui::FullOutput, bool) {
    ctx.style_mut(|style| style.animation_time = animation_time);
    let mut changed = false;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
            time: Some(time),
            events,
            ..Default::default()
        },
        |ctx| {
            repaint::begin_frame(ctx, live, false, false);
            egui::CentralPanel::default().show(ctx, |ui| {
                changed = draw_beat_fx(ui, effect, 1, 0, 0.0, 48_000);
            });
        },
    );
    (output, changed)
}

fn click_text_at(
    ctx: &egui::Context,
    effect: &mut BuiltinEffect,
    time: f64,
    events_source: impl Fn(&egui::FullOutput) -> Pos2,
) -> (egui::FullOutput, bool) {
    let (output, _) = frame_at(ctx, effect, time, Vec::new(), 0.0);
    let pos = events_source(&output);
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = frame_at(
        ctx,
        effect,
        time + 0.01,
        vec![egui::Event::PointerMoved(pos), button(true)],
        0.0,
    );
    frame_at(
        ctx,
        effect,
        time + 0.02,
        vec![egui::Event::PointerMoved(pos), button(false)],
        0.0,
    )
}

#[test]
fn modulation_panels_use_pages_with_at_most_four_colour_wired_controls() {
    let ctx = eg_test_context();

    let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
    let (output, changed) = panel_frame(&ctx, &mut flanger, Vec::new());
    assert!(!changed);
    for label in ["1 sweep", "2 motion", "depth", "delay", "feedback", "mix"] {
        assert!(has_text(&output, label), "flanger panel lacks {label}");
    }
    let (_, _) = click_text_at(&ctx, &mut flanger, 1.0, |output| {
        text_center(output, "2 motion")
    });
    let (output, _) = frame_at(&ctx, &mut flanger, 2.0, Vec::new(), 0.0);
    for label in ["sync", "rate", "through zero"] {
        assert!(
            has_text(&output, label),
            "flanger motion page lacks {label}"
        );
    }
    assert!(!flanger.beat.flanger.through_zero);
    let (_, changed) = click_text_at(&ctx, &mut flanger, 3.0, |output| {
        text_center(output, "through zero")
    });
    assert!(changed, "clicking through zero reports an edit");
    assert!(flanger.beat.flanger.through_zero);

    let mut phaser = BuiltinEffect::new(BuiltinEffectKind::Phaser);
    let (output, changed) = panel_frame(&ctx, &mut phaser, Vec::new());
    assert!(!changed);
    for label in [
        "1 notch", "2 motion", "depth", "centre", "stages", "feedback",
    ] {
        assert!(has_text(&output, label), "phaser notch page lacks {label}");
    }
    let _ = phaser;

    let mut pan = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
    let ctx = eg_test_context();
    let (output, changed) = panel_frame(&ctx, &mut pan, Vec::new());
    assert!(!changed);
    for label in ["1 swing", "2 clock", "shape", "depth", "phase", "mode"] {
        assert!(
            has_text(&output, label),
            "auto pan swing page lacks {label}"
        );
    }
    let (_, _) = click_text_at(&ctx, &mut pan, 1.0, |output| text_center(output, "2 clock"));
    let (output, _) = frame_at(&ctx, &mut pan, 2.0, Vec::new(), 0.0);
    for label in ["sync", "rate"] {
        assert!(
            has_text(&output, label),
            "auto pan clock page lacks {label}"
        );
    }
}

fn stage_signature(
    ctx: &egui::Context,
    kind: BuiltinEffectKind,
    values: &[f32],
    page: usize,
    enabled: bool,
) -> (String, Vec<Color32>) {
    let mut output_shapes = Vec::new();
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 140.0))),
            time: Some(1.0),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    let rect = Rect::from_min_size(Pos2::new(8.0, 8.0), Vec2::new(328.0, 108.0));
                    modulation_face::paint_stage(
                        ui.painter(),
                        rect,
                        kind,
                        values,
                        page,
                        enabled,
                        false,
                        0.0,
                    );
                });
        },
    );
    output_shapes.extend(output.shapes);
    fn collect(shape: &egui::epaint::Shape, out: &mut Vec<Color32>) {
        match shape {
            egui::epaint::Shape::LineSegment { stroke, .. } => out.push(stroke.color),
            egui::epaint::Shape::Path(path) => {
                if let egui::epaint::ColorMode::Solid(color) = path.stroke.color {
                    out.push(color);
                }
            }
            egui::epaint::Shape::Circle(circle) => {
                out.push(circle.fill);
                out.push(circle.stroke.color);
            }
            egui::epaint::Shape::Rect(rect) => {
                out.push(rect.fill);
                out.push(rect.stroke.color);
            }
            egui::epaint::Shape::Text(text) => out.push(text.fallback_color),
            egui::epaint::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect(shape, out);
                }
            }
            _ => {}
        }
    }
    let mut colors = Vec::new();
    for shape in &output_shapes {
        collect(&shape.shape, &mut colors);
    }
    (format!("{output_shapes:?}"), colors)
}

#[test]
fn modulation_stage_visuals_are_parameter_driven_and_colour_wired() {
    let ctx = eg_test_context();
    let palette = [EG_COBALT, EG_AMBER, EG_BONE, EG_EMBER];
    for kind in [
        BuiltinEffectKind::Flanger,
        BuiltinEffectKind::Phaser,
        BuiltinEffectKind::AutoPan,
    ] {
        let pages = modulation_face::pages(kind);
        assert_eq!(pages.len(), 2);
        let mut seen = std::collections::BTreeSet::new();
        for (page_index, page) in pages.iter().enumerate() {
            assert!(
                !page.params.is_empty() && page.params.len() <= 4,
                "{kind:?} {} has {} controls",
                page.name,
                page.params.len()
            );
            for &param in page.params {
                assert!(seen.insert(param), "{kind:?} duplicates control {param}");
            }
            let effect = BuiltinEffect::new(kind);
            let defaults = effect.param_values();
            let (_, colors) = stage_signature(&ctx, kind, &defaults, page_index, true);
            for (slot, &param) in page.params.iter().enumerate() {
                assert!(
                    colors.contains(&palette[slot]),
                    "{kind:?} page {} control {param} lacks its colour",
                    page.name
                );
                let info = daw_core::params::effect_param_info(kind, param).unwrap();
                let mut before = effect.clone();
                let mut after = effect.clone();
                let alternative = if param == daw_core::EffectParam::ModPhase as u16 {
                    180.0
                } else if info.taper == daw_core::params::ParamTaper::Stepped
                    || (info.min == 0.0 && info.max == 1.0)
                {
                    if defaults[usize::from(param)] >= (info.min + info.max) * 0.5 {
                        info.min
                    } else {
                        info.max
                    }
                } else if defaults[usize::from(param)] <= (info.min + info.max) * 0.5 {
                    info.max
                } else {
                    info.min
                };
                before.set_param_value(param, defaults[usize::from(param)]);
                after.set_param_value(param, alternative);
                let before_values = before.param_values();
                let after_values = after.param_values();
                assert_ne!(
                    before_values[usize::from(param)],
                    after_values[usize::from(param)]
                );
                let (before_sig, _) = stage_signature(&ctx, kind, &before_values, page_index, true);
                let (after_sig, _) = stage_signature(&ctx, kind, &after_values, page_index, true);
                assert_ne!(
                    before_sig, after_sig,
                    "{kind:?} page {} parameter {param} does not drive its actor",
                    page.name
                );
            }
        }
        let expected = match kind {
            BuiltinEffectKind::Flanger => 7,
            BuiltinEffectKind::Phaser => 8,
            BuiltinEffectKind::AutoPan => 6,
            _ => 0,
        };
        assert_eq!(
            seen.len(),
            expected,
            "{kind:?} pages must expose every control"
        );
    }
}

fn knob_center(output: &egui::FullOutput, label: &str) -> Pos2 {
    let label_pos = text_center(output, label);
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Circle(circle)
                if (circle.radius - 8.0).abs() < 0.2
                    && (circle.center.x - label_pos.x).abs() < 30.0
                    && circle.center.y < label_pos.y
                    && label_pos.y - circle.center.y < 90.0 =>
            {
                Some(circle.center)
            }
            _ => None,
        })
        .min_by(|a, b| {
            (label_pos.y - a.y)
                .abs()
                .total_cmp(&(label_pos.y - b.y).abs())
        })
        .unwrap_or_else(|| panic!("missing knob for label {label:?} near {label_pos:?}"))
}

fn wheel_event(notches: f32) -> egui::Event {
    egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: Vec2::new(0.0, notches),
        modifiers: egui::Modifiers::NONE,
    }
}

fn single_effect_studio(kind: BuiltinEffectKind) -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    let id = studio.project.tracks[0].id;
    studio.selected_track = Some(id);
    studio.project.track_mut(id).unwrap().effects = vec![BuiltinEffect::new(kind)];
    studio
}

fn click_chain_text(ctx: &egui::Context, studio: &mut Studio, label: &str) {
    let output = chain_frame(ctx, studio, Vec::new());
    let pos = text_center(&output, label);
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = chain_frame(
        ctx,
        studio,
        vec![egui::Event::PointerMoved(pos), button(true)],
    );
    let _ = chain_frame(
        ctx,
        studio,
        vec![egui::Event::PointerMoved(pos), button(false)],
    );
}

#[test]
fn stepped_modulation_controls_accept_wheels_and_slow_multi_frame_drags() {
    // Auto Pan Mode and Shape: one line-unit wheel notch per frame.
    let ctx = eg_test_context();
    let mut studio = single_effect_studio(BuiltinEffectKind::AutoPan);
    let output = chain_frame(&ctx, &mut studio, Vec::new());
    let mode = knob_center(&output, "mode");
    assert_eq!(
        studio.project.tracks[0].effects[0].beat.auto_pan.mode,
        daw_core::AutoPanMode::Pan
    );
    for _ in 0..30 {
        let _ = chain_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(mode), wheel_event(-1.0)],
        );
    }
    assert_eq!(
        studio.project.tracks[0].effects[0].beat.auto_pan.mode,
        daw_core::AutoPanMode::Tremolo,
        "repeated wheel notches must reach the next mode"
    );
    let output = chain_frame(&ctx, &mut studio, Vec::new());
    assert!(
        has_text(&output, "tremolo"),
        "mode readout follows the saved choice"
    );
    let shape = knob_center(&output, "shape");
    assert_eq!(
        studio.project.tracks[0].effects[0].beat.auto_pan.shape,
        daw_core::ModShape::Sine
    );
    for _ in 0..20 {
        let _ = chain_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(shape), wheel_event(1.0)],
        );
    }
    assert_eq!(
        studio.project.tracks[0].effects[0].beat.auto_pan.shape,
        daw_core::ModShape::Triangle,
        "shape wheel steps accumulate"
    );

    // Slow multi-frame drag across 120 pt: Pan -> Tremolo.
    let ctx = eg_test_context();
    let mut studio = single_effect_studio(BuiltinEffectKind::AutoPan);
    let output = chain_frame(&ctx, &mut studio, Vec::new());
    let start = knob_center(&output, "mode");
    let down = egui::Event::PointerButton {
        pos: start,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = chain_frame(
        &ctx,
        &mut studio,
        vec![egui::Event::PointerMoved(start), down],
    );
    let mut end = start;
    for step in 1..=40 {
        end = start + Vec2::new(0.0, 3.0 * step as f32);
        let _ = chain_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(end)]);
    }
    let up = egui::Event::PointerButton {
        pos: end,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = chain_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(end), up]);
    assert_eq!(
        studio.project.tracks[0].effects[0].beat.auto_pan.mode,
        daw_core::AutoPanMode::Tremolo,
        "a slow 120 pt drag must accumulate across frames"
    );

    // Phaser Stages: wheel steps through the integer stages.
    let ctx = eg_test_context();
    let mut studio = single_effect_studio(BuiltinEffectKind::Phaser);
    let output = chain_frame(&ctx, &mut studio, Vec::new());
    let stages = knob_center(&output, "stages");
    let before = studio.project.tracks[0].effects[0].beat.phaser.stages;
    for _ in 0..20 {
        let _ = chain_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(stages), wheel_event(1.0)],
        );
    }
    let after = studio.project.tracks[0].effects[0].beat.phaser.stages;
    assert!(
        after > before,
        "stage wheel steps changed {before} to {after}"
    );

    // Flanger Sync on the motion page: wheel steps through divisions.
    let ctx = eg_test_context();
    let mut studio = single_effect_studio(BuiltinEffectKind::Flanger);
    click_chain_text(&ctx, &mut studio, "2 motion");
    let output = chain_frame(&ctx, &mut studio, Vec::new());
    let sync = knob_center(&output, "sync");
    let before = studio.project.tracks[0].effects[0].beat.flanger.sync;
    for _ in 0..30 {
        let _ = chain_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(sync), wheel_event(1.0)],
        );
    }
    let after = studio.project.tracks[0].effects[0].beat.flanger.sync;
    assert_ne!(before, after, "sync wheel steps move the saved division");
}

#[test]
fn modulation_face_sways_only_while_the_song_moves() {
    for kind in [
        BuiltinEffectKind::Flanger,
        BuiltinEffectKind::Phaser,
        BuiltinEffectKind::AutoPan,
    ] {
        let ctx = eg_test_context();
        let mut effect = BuiltinEffect::new(kind);
        let mut draw = |time: f64, live: bool, animation_time: f32, enabled: bool| {
            effect.enabled = enabled;
            let (output, _) =
                song_frame_at(&ctx, &mut effect, time, Vec::new(), animation_time, live);
            let due = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            (output, due)
        };
        for warm in 0..3 {
            draw(f64::from(warm) * 0.1, false, 0.1, true);
        }
        let (stopped, due) = draw(1.0, false, 0.1, true);
        assert_eq!(due, std::time::Duration::MAX, "{kind:?} stopped");
        let (later, _) = draw(1.7, false, 0.1, true);
        assert!(later.shapes == stopped.shapes, "{kind:?} moved by itself");

        let (first, due) = draw(2.0, true, 0.1, true);
        assert_eq!(due, repaint::MOTION, "the playhead's frames, no others");
        let (second, _) = draw(2.6, true, 0.1, true);
        assert!(second.shapes != first.shapes, "{kind:?} sways");

        // A minute without input, reduced motion and bypass hold it even then.
        // Only the last two need a word of explanation.
        for (time, animation_time, enabled, label) in [
            (62.0, 0.1, true, None),
            (64.0, 0.0, true, Some("■ still")),
            (66.0, 0.1, false, Some("bypassed")),
        ] {
            let (held, _) = draw(time, true, animation_time, enabled);
            let (later, _) = draw(time + 0.7, true, animation_time, enabled);
            assert!(later.shapes == held.shapes, "{kind:?} at {time} s");
            for word in ["■ still", "bypassed"] {
                assert_eq!(
                    has_text(&held, word),
                    label == Some(word),
                    "{kind:?} {word}"
                );
            }
        }
    }
}

#[test]
fn modulation_face_stage_paint_budget_is_measured() {
    use crate::studio::test_cpu::thread_cpu_time;
    let ctx = eg_test_context();
    let mut worst = 0.0_f64;
    for kind in [
        BuiltinEffectKind::Flanger,
        BuiltinEffectKind::Phaser,
        BuiltinEffectKind::AutoPan,
    ] {
        let effect = BuiltinEffect::new(kind);
        let values = effect.param_values();
        for page in 0..2 {
            let mut total = std::time::Duration::ZERO;
            let frames = 60_u32;
            for frame in 0..frames {
                let start = std::cell::Cell::new(std::time::Duration::ZERO);
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 140.0))),
                        time: Some(f64::from(frame) * 0.033),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default()
                            .frame(egui::Frame::NONE)
                            .show(ctx, |ui| {
                                let rect = Rect::from_min_size(
                                    Pos2::new(8.0, 8.0),
                                    Vec2::new(328.0, 108.0),
                                );
                                let begin = thread_cpu_time();
                                modulation_face::paint_stage(
                                    ui.painter(),
                                    rect,
                                    kind,
                                    &values,
                                    page,
                                    true,
                                    false,
                                    0.0,
                                );
                                start.set(thread_cpu_time() - begin);
                            });
                    },
                );
                total += start.get();
            }
            let average_us = total.as_secs_f64() * 1e6 / f64::from(frames);
            eprintln!("MODULATION_FACE_PAINT kind={kind:?} page={page} avg_us={average_us:.1}");
            worst = worst.max(average_us);
            assert!(
                average_us < 1000.0,
                "{kind:?} page {page} stage paint {average_us:.1} us exceeds 1 ms"
            );
        }
    }
    eprintln!("MODULATION_FACE_PAINT worst_avg_us={worst:.1}");
}

fn chain_frame(
    ctx: &egui::Context,
    studio: &mut Studio,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1_600.0, 900.0))),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default()
                .show(ctx, |ui| studio.draw_effect_chain(ui, DEVICE_HEIGHT));
        },
    )
}

#[test]
fn modulation_device_cards_click_through_and_pages_stay_live() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    let id = studio.project.tracks[0].id;
    studio.selected_track = Some(id);
    studio.project.track_mut(id).unwrap().effects = vec![
        BuiltinEffect::new(BuiltinEffectKind::Flanger),
        BuiltinEffect::new(BuiltinEffectKind::AutoPan),
    ];
    let output = chain_frame(&ctx, &mut studio, Vec::new());
    let pos = text_center(&output, "2 motion");
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = chain_frame(
        &ctx,
        &mut studio,
        vec![egui::Event::PointerMoved(pos), button(true)],
    );
    let _ = chain_frame(
        &ctx,
        &mut studio,
        vec![egui::Event::PointerMoved(pos), button(false)],
    );
    let output = chain_frame(&ctx, &mut studio, Vec::new());
    let pos = text_center(&output, "through zero");
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = chain_frame(
        &ctx,
        &mut studio,
        vec![egui::Event::PointerMoved(pos), button(true)],
    );
    let _ = chain_frame(
        &ctx,
        &mut studio,
        vec![egui::Event::PointerMoved(pos), button(false)],
    );
    assert!(
        studio.project.tracks[0].effects[0]
            .beat
            .flanger
            .through_zero,
        "the card click edits the saved device"
    );
    assert!(
        studio.fx_rebuild_pending,
        "through-zero from the card requests a latency rebuild"
    );
    studio.fx_rebuild_pending = false;
    let output = chain_frame(&ctx, &mut studio, Vec::new());
    let pos = text_center(&output, "2 clock");
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = chain_frame(
        &ctx,
        &mut studio,
        vec![egui::Event::PointerMoved(pos), button(true)],
    );
    let _ = chain_frame(
        &ctx,
        &mut studio,
        vec![egui::Event::PointerMoved(pos), button(false)],
    );
    assert!(
        !studio.fx_rebuild_pending,
        "changing pages never requests a graph rebuild"
    );
}

fn live_mod_graph(rate: u32, effect: &BuiltinEffect) -> daw_engine::AudioGraph {
    use daw_engine::{GraphBuilder, NodeSpec, Source};
    let mut builder = GraphBuilder::new(rate);
    let mut node = NodeSpec::audio(
        1,
        Source::Tone {
            frequency_hz: 220.0,
            phase: 0.0,
        },
    );
    node.effects = daw_engine::effects::EffectRack::prepare_with_tempo(
        std::slice::from_ref(effect),
        rate,
        daw_engine::beat_effects::RackTempo::default(),
    );
    builder
        .add_node(node)
        .add_node(NodeSpec::master(9))
        .route(1, 9, 1.0);
    builder.build().unwrap()
}

fn assert_live_mod_transition(
    rate: u32,
    old_effect: &BuiltinEffect,
    new_effect: &BuiltinEffect,
    expected_latency: u64,
) {
    use daw_engine::{EngineCommand, create_engine, engine::LIVE_SWAP_FADE_FRAMES};
    const BLOCK: usize = 128;
    const PRE_BLOCKS: usize = 24;
    const POST_BLOCKS: usize = 96;
    let old_graph = live_mod_graph(rate, old_effect);
    let new_graph = live_mod_graph(rate, new_effect);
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
    let mut reference = Vec::new();
    let (mut ref_controller, mut ref_engine) = create_engine(live_mod_graph(rate, new_effect));
    ref_controller.immediate(EngineCommand::Play).unwrap();
    for _ in 0..(PRE_BLOCKS + POST_BLOCKS) {
        ref_engine.process_interleaved(&mut buffer, 2);
        reference.extend(buffer.chunks_exact(2).map(|frame| frame[0]));
    }
    let steady = (actual[swap - 2048..swap]
        .iter()
        .map(|sample| sample * sample)
        .sum::<f32>()
        / 2048.0)
        .sqrt();
    assert!(steady > 0.02, "{rate}: audible tone before swap");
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
        "live preset/A-B swap at {rate} dropped audio: min {min_rms}, steady {steady}"
    );
    let max_step = actual[swap - 256..settled + 256]
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0_f32, f32::max);
    assert!(max_step < 0.05, "live swap at {rate} clicked: {max_step}");
    let diff = actual[settled..]
        .iter()
        .zip(&reference[settled..])
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max);
    assert!(
        diff < 1e-5,
        "live preset/A-B swap at {rate} lost history: diff {diff}"
    );
}

fn modulation_studio(rate: u32) -> (Studio, u64, u64) {
    let mut studio = Studio::with_sample_rate(rate);
    studio.project.tracks.clear();
    let mut track = Track::new(1, "Mod", TrackKind::Audio);
    let mut effect = BuiltinEffect::new(BuiltinEffectKind::Flanger);
    effect.beat.flanger.sync = daw_core::LfoSync::Free;
    effect.beat.flanger.rate_hz = 0.8;
    effect.beat.flanger.depth = 0.6;
    effect.beat.flanger.delay_ms = 8.0;
    effect.beat.flanger.feedback = 0.0;
    effect.wet = 0.55;
    let uid = effect.uid;
    track.effects.push(effect);
    studio.project.tracks.push(track);
    studio.selected_track = Some(1);
    studio.history = ProjectHistory::new(&studio.project);
    (studio, 1, uid)
}

#[test]
fn through_zero_preset_and_ab_live_graph_transitions_preserve_history_at_48_and_96_khz() {
    for rate in [48_000, 96_000] {
        let reference = daw_engine::beat_effects::flanger_reference_frames(rate) as u64;

        // Preset path through apply_device_preset: same structural
        // latency change as the factory Through Zero preset.
        let (mut studio, track, uid) = modulation_studio(rate);
        let target = PresetTarget::Effect { track, uid };
        let old_effect = studio.effect_chain(track).unwrap()[0].clone();
        let mut new_effect = old_effect.clone();
        new_effect.beat.flanger.through_zero = true;
        let preset = daw_core::effect_preset(&new_effect, "Through Zero");
        studio
            .apply_device_preset(target, &preset)
            .expect("preset applies");
        assert!(studio.fx_rebuild_pending, "preset requests latency rebuild");
        let applied = studio.effect_chain(track).unwrap()[0].clone();
        assert_eq!(applied.uid, uid, "preset keeps device identity");
        assert!(applied.beat.flanger.through_zero);
        assert_live_mod_transition(rate, &old_effect, &applied, reference);
        studio.fx_rebuild_pending = false;
        let back = daw_core::effect_preset(&old_effect, "Normal");
        studio.apply_device_preset(target, &back).unwrap();
        assert!(studio.fx_rebuild_pending);
        let restored = studio.effect_chain(track).unwrap()[0].clone();
        assert_live_mod_transition(rate, &applied, &restored, 0);

        // A/B path: switching sides changes structural mode and must
        // keep the flanger's history through the live swap.
        let (mut studio, track, uid) = modulation_studio(rate);
        let target = PresetTarget::Effect { track, uid };
        studio.switch_ab(target, daw_core::AbSide::B);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        studio.effect_chain_mut(track).unwrap()[0]
            .beat
            .flanger
            .through_zero = true;
        studio.fx_rebuild_pending = false;
        studio.switch_ab(target, daw_core::AbSide::A);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.fx_rebuild_pending);
        let side_a = studio.effect_chain(track).unwrap()[0].clone();
        assert!(!side_a.beat.flanger.through_zero);
        studio.fx_rebuild_pending = false;
        studio.switch_ab(target, daw_core::AbSide::B);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.fx_rebuild_pending);
        let side_b = studio.effect_chain(track).unwrap()[0].clone();
        assert!(side_b.beat.flanger.through_zero);
        assert_eq!(side_b.uid, uid);
        assert_live_mod_transition(rate, &side_a, &side_b, reference);
        assert_live_mod_transition(rate, &side_b, &side_a, 0);
    }
}

#[test]
fn choice_values_round_trip_through_the_bank_index() {
    let all = daw_core::DelaySync::ALL;
    for (i, choice) in all.iter().enumerate() {
        assert_eq!(daw_core::choice_index(&all, *choice), i as f32);
        assert_eq!(daw_core::choice_at(&all, i as f32), *choice);
    }
    assert_eq!(daw_core::choice_at(&all, 99.0), daw_core::DelaySync::Bar);
    assert_eq!(
        daw_core::choice_at(&all, f32::NAN),
        daw_core::DelaySync::Free
    );
}

fn wheel_panel_frames(
    ctx: &egui::Context,
    effect: &mut BuiltinEffect,
    pos: Pos2,
    notches: f32,
    frames: usize,
) {
    for _ in 0..frames {
        let _ = panel_frame(
            ctx,
            effect,
            vec![egui::Event::PointerMoved(pos), wheel_event(notches)],
        );
    }
}

#[test]
fn stepped_knob_preserves_signed_reversal_across_wheel_endpoints() {
    for start_mode in [daw_core::AutoPanMode::Pan, daw_core::AutoPanMode::Tremolo] {
        let ctx = eg_test_context();
        let mut effect = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
        effect.beat.auto_pan.mode = start_mode;
        let (output, _) = panel_frame(&ctx, &mut effect, Vec::new());
        let knob = knob_center(&output, "mode");
        let toward_other = if start_mode == daw_core::AutoPanMode::Pan {
            -1.0_f32
        } else {
            1.0_f32
        };
        let toward_start = -toward_other;

        // 20 detents toward the opposite endpoint, then exactly back:
        // the return travel must cancel the accumulated input.
        wheel_panel_frames(&ctx, &mut effect, knob, toward_other, 20);
        assert_eq!(effect.beat.auto_pan.mode, start_mode);
        wheel_panel_frames(&ctx, &mut effect, knob, toward_start, 20);
        assert_eq!(effect.beat.auto_pan.mode, start_mode);
        wheel_panel_frames(&ctx, &mut effect, knob, toward_other, 6);
        assert_eq!(
            effect.beat.auto_pan.mode, start_mode,
            "{start_mode:?}: six detents after reversing from {start_mode:?} endpoint must stay at {start_mode:?}"
        );

        // Sustained input in the same direction still crosses the next step.
        wheel_panel_frames(&ctx, &mut effect, knob, toward_other, 20);
        assert_ne!(
            effect.beat.auto_pan.mode, start_mode,
            "{start_mode:?}: sustained wheel input reaches the other mode"
        );
    }
}

#[test]
fn stepped_knob_preserves_signed_reversal_across_drag_endpoints() {
    for start_mode in [daw_core::AutoPanMode::Pan, daw_core::AutoPanMode::Tremolo] {
        let ctx = eg_test_context();
        let mut effect = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
        effect.beat.auto_pan.mode = start_mode;
        let (output, _) = panel_frame(&ctx, &mut effect, Vec::new());
        let start = knob_center(&output, "mode");
        let toward_other = if start_mode == daw_core::AutoPanMode::Pan {
            4.0_f32
        } else {
            -4.0_f32
        };
        let toward_start = -toward_other;
        let down = egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = panel_frame(
            &ctx,
            &mut effect,
            vec![egui::Event::PointerMoved(start), down],
        );
        let mut pos = start;
        let mut drag = |effect: &mut BuiltinEffect, delta_y: f32, frames: usize| {
            for _ in 0..frames {
                pos.y += delta_y;
                let _ = panel_frame(&ctx, effect, vec![egui::Event::PointerMoved(pos)]);
            }
        };
        drag(&mut effect, toward_other, 16);
        assert_eq!(effect.beat.auto_pan.mode, start_mode);
        drag(&mut effect, toward_start, 16);
        assert_eq!(effect.beat.auto_pan.mode, start_mode);
        drag(&mut effect, toward_other, 6);
        assert_eq!(
            effect.beat.auto_pan.mode, start_mode,
            "{start_mode:?}: six drag frames after reversing from {start_mode:?} endpoint must stay at {start_mode:?}"
        );
        drag(&mut effect, toward_other, 20);
        assert_ne!(
            effect.beat.auto_pan.mode, start_mode,
            "{start_mode:?}: sustained drag input reaches the other mode"
        );
        let up = egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = panel_frame(&ctx, &mut effect, vec![egui::Event::PointerMoved(pos), up]);
    }
}

fn tempo_synced_studio(
    map: daw_core::TempoMap,
    meters: &[(u32, daw_core::TimeSignature)],
    sync: daw_core::LfoSync,
) -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks.clear();
    studio.project.tempo_map = map;
    studio.project.meter_changes = meters.to_vec();
    let mut track = Track::new(1, "Sync Mod", TrackKind::Midi);
    let duration = daw_core::MusicalTime::from_ticks(32 * PPQ);
    let note = MidiNote {
        expression: None,
        step: Default::default(),
        pitch: 69,
        start: daw_core::MusicalTime::ZERO,
        duration,
        velocity: 100,
        muted: false,
    };
    track.clips.push(Clip {
        id: 2,
        start: daw_core::MusicalTime::ZERO,
        duration,
        kind: ClipKind::Midi(MidiClip::new(vec![note])),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    let mut effect = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
    effect.beat.auto_pan.mode = daw_core::AutoPanMode::Tremolo;
    effect.beat.auto_pan.shape = daw_core::ModShape::Square;
    effect.beat.auto_pan.sync = sync;
    effect.beat.auto_pan.rate_hz = 1.0;
    effect.beat.auto_pan.depth = 1.0;
    effect.beat.auto_pan.phase_deg = 0.0;
    track.effects.push(effect);
    studio.project.tracks.push(track);
    studio.selected_track = Some(1);
    studio
}

fn render_live_graph(graph: daw_engine::AudioGraph, frames: usize) -> Vec<f32> {
    let (mut controller, mut engine) = daw_engine::create_engine(graph);
    controller
        .immediate(daw_engine::EngineCommand::Play)
        .unwrap();
    let mut samples = Vec::with_capacity(frames);
    let mut buffer = [0.0_f32; 512];
    while samples.len() < frames {
        let take = (frames - samples.len()).min(buffer.len() / 2);
        engine.process_interleaved(&mut buffer[..take * 2], 2);
        samples.extend(buffer[..take * 2].chunks_exact(2).map(|frame| frame[0]));
    }
    samples
}

fn render_export_graph(graph: daw_engine::AudioGraph, frames: usize) -> Vec<f32> {
    render_export_stereo(graph, frames)
        .into_iter()
        .map(|[left, _]| left)
        .collect()
}

fn render_export_stereo(graph: daw_engine::AudioGraph, frames: usize) -> Vec<[f32; 2]> {
    let mut samples = Vec::with_capacity(frames);
    daw_engine::render_offline(graph, frames as u64, &[], |chunk| {
        samples.extend(chunk.chunks_exact(2).map(|frame| [frame[0], frame[1]]));
        Ok::<(), String>(())
    })
    .unwrap();
    samples
}

fn studio_timeline_rms(samples: &[f32], center: usize, half: usize) -> f32 {
    let start = center.saturating_sub(half);
    let end = (center + half).min(samples.len());
    (samples[start..end]
        .iter()
        .map(|sample| sample * sample)
        .sum::<f32>()
        / (end - start).max(1) as f32)
        .sqrt()
}

fn check_studio_timeline(samples: &[f32], label: &str, phase_at: impl Fn(usize) -> f64) -> String {
    let mut checked = 0;
    let mut audible_peak = 0.0_f32;
    for frame in (4_000..samples.len() - 500).step_by(3_000) {
        let phase = phase_at(frame).rem_euclid(1.0);
        let level = studio_timeline_rms(samples, frame, 96);
        if (0.10..=0.40).contains(&phase) {
            if level <= 0.02 {
                return format!(
                    "{label} frame {frame} phase {phase:.3}: expected audible, got rms {level:.4}"
                );
            }
            audible_peak = audible_peak.max(level);
            checked += 1;
        } else if (0.60..=0.90).contains(&phase) {
            if level >= 0.01 {
                return format!(
                    "{label} frame {frame} phase {phase:.3}: expected muted, got rms {level:.4}"
                );
            }
            checked += 1;
        }
    }
    if checked < 4 || audible_peak <= 0.02 {
        format!("{label}: too few checked windows ({checked}), peak {audible_peak:.4}")
    } else {
        String::new()
    }
}

#[test]
fn studio_live_and_export_follow_tempo_steps_ramps_and_meter_changes() {
    use daw_core::time::{Tempo, TempoTimeline};
    use daw_core::{LfoSync, MusicalTime, TempoMap, TimeSignature};

    let check = |label: &str,
                 map: &TempoMap,
                 meters: &[(u32, TimeSignature)],
                 sync: LfoSync,
                 frames: usize,
                 phase_at: &dyn Fn(usize) -> f64| {
        let mut live_studio = tempo_synced_studio(map.clone(), meters, sync);
        let live_schedule = live_studio.compiled_arrangement_schedule();
        let mut live_graph = live_studio.compiled_graph_with_live(false).unwrap();
        live_graph.set_sequencer(daw_engine::ArrangementSequencer::new(&live_schedule));
        let live = render_live_graph(live_graph, frames);
        let mut export_studio = tempo_synced_studio(map.clone(), meters, sync);
        let export_schedule = export_studio.compiled_arrangement_schedule();
        let mut compiled_export = export_studio.compiled_plugin_export_graph().unwrap();
        compiled_export
            .graph
            .set_sequencer(daw_engine::ArrangementSequencer::new(&export_schedule));
        let exported = render_export_graph(compiled_export.graph, frames);
        let live_issue = check_studio_timeline(&live, &format!("live {label}"), phase_at);
        let export_issue = check_studio_timeline(&exported, &format!("export {label}"), phase_at);
        assert!(
            live_issue.is_empty() && export_issue.is_empty(),
            "{live_issue}\n{export_issue}"
        );
        assert_eq!(live, exported, "{label}: export must match live playback");
    };

    // Step: 120 -> 60 bpm at half a quarter note.
    let mut step_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    step_map
        .insert(MusicalTime::from_ticks(480), Tempo::from_bpm(60.0).unwrap())
        .unwrap();
    let step_timeline = TempoTimeline::new(&step_map, 48_000).unwrap();
    check(
        "tempo step",
        &step_map,
        &[],
        LfoSync::L2,
        150_000,
        &|frame| {
            let (tick, _) = step_timeline.position_at_frame(frame as f64);
            (tick / PPQ as f64) / 2.0
        },
    );

    // Ramp: 120 -> 60 bpm linearly over four quarters.
    let mut ramp_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    ramp_map
        .insert(
            MusicalTime::from_ticks(3_840),
            Tempo::from_bpm(60.0).unwrap(),
        )
        .unwrap();
    assert!(ramp_map.set_ramp(MusicalTime::ZERO, true));
    let ramp_timeline = TempoTimeline::new(&ramp_map, 48_000).unwrap();
    check(
        "tempo ramp",
        &ramp_map,
        &[],
        LfoSync::L2,
        180_000,
        &|frame| {
            let (tick, _) = ramp_timeline.position_at_frame(frame as f64);
            (tick / PPQ as f64) / 2.0
        },
    );

    // Meter: 4/4 for bar 0, then 3/4 from bar 1 with a bar-synced LFO.
    let meter_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    let changes = [(1_u32, TimeSignature::new(3, 4).unwrap())];
    check(
        "meter change",
        &meter_map,
        &changes,
        LfoSync::Bar,
        180_000,
        &|frame| {
            if frame < 96_000 {
                frame as f64 / 96_000.0
            } else {
                (1.0 + (frame - 96_000) as f64 / 72_000.0).rem_euclid(1.0)
            }
        },
    );
}

/// Frames of the stereo song below that both renderers cover.
const STEREO_SONG_FRAMES: usize = 216_000;
/// A seek resets the auto-pan gain smoother and a wrap jumps its target.
/// The 2 ms one-pole then needs about 1,100 frames to land exactly on its
/// target again. Only this window after a jump is not compared to export.
const STEREO_SETTLE_FRAMES: usize = 2_048;
/// Half cycles of the bar-synced square LFO, worked out by hand:
/// `(first project frame, right channel is the loud one)`.
///
/// Bar 0 is 4/4 at 120 BPM (24,000 frames per quarter). 3/4 starts at
/// tick 3,840 = frame 96,000, and 160 BPM (18,000 frames per quarter) at
/// tick 4,800 = frame 120,000, inside bar 1.
const STEREO_HALF_CYCLES: [(u64, bool); 7] = [
    (0, true),
    (48_000, false),
    (96_000, true),
    (129_000, false),
    (156_000, true),
    (183_000, false),
    (210_000, true),
];

/// One output frame with the project frame it was rendered for.
type PlacedStereo = (u64, [f32; 2]);

fn stereo_song_map() -> daw_core::TempoMap {
    let mut map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    map.insert(
        MusicalTime::from_ticks(5 * PPQ),
        Tempo::from_bpm(160.0).unwrap(),
    )
    .unwrap();
    map
}

fn stereo_song_meters() -> [(u32, TimeSignature); 1] {
    [(1, TimeSignature::new(3, 4).unwrap())]
}

/// `tempo_synced_studio` with opposed left/right modulation and one note
/// per quarter. Every note has its own pitch, so PCM from a wrong song
/// position cannot match. The sine voice restarts at phase zero and has no
/// release, so playback entering on a quarter must equal linear export.
fn stereo_synced_studio(map: daw_core::TempoMap, meters: &[(u32, TimeSignature)]) -> Studio {
    let mut studio = tempo_synced_studio(map, meters, daw_core::LfoSync::Bar);
    studio.view = View::Arrangement;
    studio.playback_view = View::Arrangement;
    let track = &mut studio.project.tracks[0];
    let pan = &mut track.effects[0].beat.auto_pan;
    pan.mode = daw_core::AutoPanMode::Pan;
    // Below full depth, so the quiet channel still carries signal.
    pan.depth = 0.8;
    let ClipKind::Midi(midi) = &mut track.clips[0].kind else {
        unreachable!()
    };
    midi.notes = (0..12_u8)
        .map(|quarter| MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 57 + quarter,
            start: MusicalTime::from_ticks(i64::from(quarter) * PPQ),
            duration: MusicalTime::from_ticks(PPQ * 3 / 4),
            velocity: 100,
            muted: false,
        })
        .collect();
    studio
}

fn export_stereo_song(map: daw_core::TempoMap, meters: &[(u32, TimeSignature)]) -> Vec<[f32; 2]> {
    let mut studio = stereo_synced_studio(map, meters);
    let schedule = studio.compiled_arrangement_schedule();
    let mut compiled = studio.compiled_plugin_export_graph().unwrap();
    compiled
        .graph
        .set_sequencer(ArrangementSequencer::new(&schedule));
    render_export_stereo(compiled.graph, STEREO_SONG_FRAMES)
}

/// Index into `live` of the first frame that is not exactly the exported
/// frame at the same project position.
fn first_stereo_divergence(live: &[PlacedStereo], exported: &[[f32; 2]]) -> Option<usize> {
    live.iter()
        .position(|(frame, pcm)| exported.get(*frame as usize) != Some(pcm))
}

/// Check audible frames against the hand-computed half cycles, so live and
/// export cannot pass by agreeing on the same wrong phase, on silence or
/// on a mono signal.
fn assert_stereo_half_cycles(label: &str, frames: &[PlacedStereo]) {
    let (mut left_loud, mut right_loud) = (0, 0);
    for &(frame, [left, right]) in frames {
        let &(start, expect_right) = STEREO_HALF_CYCLES
            .iter()
            .rev()
            .find(|(start, _)| *start <= frame)
            .unwrap();
        let (left, right) = (left.abs(), right.abs());
        // Skip note gaps, zero crossings and the smoothed LFO edge.
        if left.max(right) < 1e-3 || frame < start + 1_024 {
            continue;
        }
        let (loud, quiet) = if expect_right {
            right_loud += 1;
            (right, left)
        } else {
            left_loud += 1;
            (left, right)
        };
        assert!(
            loud > quiet * 3.0,
            "{label}: project frame {frame} is on the wrong LFO half: |L| {left}, |R| {right}, expected {} louder",
            if expect_right { "right" } else { "left" }
        );
    }
    assert!(
        left_loud > 1_000 && right_loud > 1_000,
        "{label}: both LFO halves must be audible, got {left_loud} left and {right_loud} right frames"
    );
}

fn assert_live_stereo_matches_export(label: &str, live: &[PlacedStereo], exported: &[[f32; 2]]) {
    let settled = &live[STEREO_SETTLE_FRAMES..];
    if let Some(index) = first_stereo_divergence(settled, exported) {
        let (frame, pcm) = settled[index];
        panic!(
            "{label}: first divergence at project frame {frame}, {} frames into the segment: live [L, R] {pcm:?}, export {:?}",
            STEREO_SETTLE_FRAMES + index,
            exported.get(frame as usize)
        );
    }
    assert_stereo_half_cycles(label, settled);
}

/// The centered sine fixture has equal input on both channels. The
/// unattenuated export channel is therefore an independent input reference.
/// Predict the 2 ms gain transition in f64, including immediately after a
/// seek or wrap, without assuming live and export have the same history.
fn first_smoothing_mismatch(
    live: &[PlacedStereo],
    exported: &[[f32; 2]],
    reference_channel: usize,
    initial: [f64; 2],
    target: [f64; 2],
) -> Option<(usize, usize)> {
    live.iter()
        .take(STEREO_SETTLE_FRAMES)
        .enumerate()
        .find_map(|(index, (frame, actual))| {
            let reference = exported[*frame as usize][reference_channel] as f64;
            if !reference.is_finite() {
                return Some((index, reference_channel));
            }
            let decay = (-((index + 1) as f64) / 96.0).exp();
            (0..2).find_map(|channel| {
                let gain = target[channel] + (initial[channel] - target[channel]) * decay;
                let expected = reference * gain;
                let tolerance = 2e-5 * reference.abs() + 1e-7;
                (!actual[channel].is_finite()
                    || (actual[channel] as f64 - expected).abs() > tolerance)
                    .then_some((index, channel))
            })
        })
}

fn assert_smoothing_matches(
    label: &str,
    live: &[PlacedStereo],
    exported: &[[f32; 2]],
    reference_channel: usize,
    initial: [f64; 2],
    target: [f64; 2],
) {
    assert!(live.len() >= STEREO_SETTLE_FRAMES);
    let peak = live.iter().take(100).fold(0.0_f32, |peak, (frame, _)| {
        peak.max(exported[*frame as usize][reference_channel].abs())
    });
    assert!(peak > 1e-3, "{label}: initial reference is silent");
    if let Some((index, channel)) =
        first_smoothing_mismatch(live, exported, reference_channel, initial, target)
    {
        panic!(
            "{label}: smoothing mismatch at project frame {}, {index} frames after jump, channel {channel}",
            live[index].0
        );
    }
    for channel in 0..2 {
        let mut silent = live[..STEREO_SETTLE_FRAMES].to_vec();
        for (_, pcm) in silent.iter_mut().take(100) {
            pcm[channel] = 0.0;
        }
        assert!(
            first_smoothing_mismatch(&silent, exported, reference_channel, initial, target)
                .is_some_and(|(index, found)| index < 100 && found == channel),
            "{label}: negative control must detect a silent interval on channel {channel}"
        );
    }
    let mut nonfinite = exported.to_vec();
    nonfinite[live[0].0 as usize][reference_channel] = f32::NAN;
    assert_eq!(
        first_smoothing_mismatch(live, &nonfinite, reference_channel, initial, target),
        Some((0, reference_channel)),
        "{label}: negative control must reject a nonfinite reference"
    );
}

/// Drives the real engine and sequencer the way Arrangement playback does
/// and places every stereo output frame on the project timeline.
struct StereoPlayback {
    controller: daw_engine::Controller,
    engine: daw_engine::RenderEngine,
    position: u64,
    loop_range: Option<(u64, u64)>,
    revision: u64,
}

impl StereoPlayback {
    fn start(studio: &mut Studio) -> Self {
        let schedule = studio.compiled_arrangement_schedule();
        let mut graph = studio.compiled_graph_with_live(true).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (controller, engine) = daw_engine::create_engine(graph);
        let mut playback = Self {
            controller,
            engine,
            position: 0,
            loop_range: None,
            revision: 0,
        };
        playback.seek(0);
        playback.controller.immediate(EngineCommand::Play).unwrap();
        playback
    }

    /// The command `Studio::seek_to_frame` sends during playback.
    fn seek(&mut self, frame: u64) {
        self.revision += 1;
        self.controller
            .seek_arrangement(frame, self.revision)
            .unwrap();
        self.position = frame;
    }

    /// Install the studio's own loop bracket in the running engine.
    fn enable_loop(&mut self, studio: &Studio) {
        self.loop_range = studio.playback_loop_frames();
        self.controller
            .immediate(studio.arrangement_loop_command())
            .unwrap();
    }

    /// Render `frames` in uneven callbacks and return them. The engine's
    /// own transport must confirm the position after every callback.
    fn play(&mut self, frames: usize) -> Vec<PlacedStereo> {
        const CALLBACKS: [usize; 5] = [128, 37, 256, 1, 441];
        let mut played = Vec::with_capacity(frames);
        let mut buffer = [0.0_f32; 512 * 2];
        let mut left = frames;
        for size in CALLBACKS.into_iter().cycle() {
            if left == 0 {
                break;
            }
            let take = size.min(left);
            self.engine.process_interleaved(&mut buffer[..take * 2], 2);
            for frame in buffer[..take * 2].chunks_exact(2) {
                played.push((self.position, [frame[0], frame[1]]));
                self.position += 1;
                if let Some((start, end)) = self.loop_range
                    && self.position == end
                {
                    self.position = start;
                }
            }
            left -= take;
            let telemetry = self.controller.telemetry();
            assert_eq!(
                (
                    telemetry.project_frame.load(Ordering::Acquire),
                    telemetry.arrangement_seek_revision.load(Ordering::Acquire),
                ),
                (self.position, self.revision),
                "engine transport position and applied seek"
            );
        }
        played
    }
}

#[test]
fn studio_stereo_lfo_matches_export_across_tempo_meter_seek_and_loop_wrap() {
    let map = stereo_song_map();
    let meters = stereo_song_meters();
    let exported = export_stereo_song(map.clone(), &meters);
    assert_eq!(exported.len(), STEREO_SONG_FRAMES);
    let placed: Vec<PlacedStereo> = (0_u64..).zip(exported.iter().copied()).collect();
    assert_stereo_half_cycles("export", &placed);

    let mut studio = stereo_synced_studio(map, &meters);
    // Quarter-note positions, where the comparison can be exact.
    let loop_start = studio.tick_to_frame(3 * PPQ);
    let tempo_change = studio.tick_to_frame(5 * PPQ);
    let loop_end = studio.tick_to_frame(8 * PPQ);
    assert_eq!(
        (loop_start, tempo_change, loop_end),
        (72_000, 120_000, 174_000)
    );

    let mut playback = StereoPlayback::start(&mut studio);
    let opening = playback.play(56_000);
    assert_live_stereo_matches_export("linear start", &opening, &exported);
    // Nothing jumped yet, so the settling window must match as well.
    assert_eq!(first_stereo_divergence(&opening, &exported), None);

    // Forward over both changes, into 3/4 at 160 BPM.
    playback.seek(loop_end);
    let forward = playback.play(42_000);
    assert_smoothing_matches(
        "forward seek",
        &forward,
        &exported,
        1,
        [1.0, 1.0],
        [0.2, 1.0],
    );
    assert_live_stereo_matches_export("forward seek", &forward, &exported);

    // Loop from 4/4 at 120 BPM to 3/4 at 160 BPM. The bracket's end is on
    // the right-loud half and its start on the left-loud half, so a clock
    // that missed the wrap is on the wrong side at once.
    studio.project.arrangement_loop = Some(daw_core::ArrangementLoop {
        start: MusicalTime::from_ticks(3 * PPQ),
        end: MusicalTime::from_ticks(8 * PPQ),
        enabled: true,
    });
    assert_eq!(studio.playback_loop_frames(), Some((loop_start, loop_end)));
    playback.enable_loop(&studio);
    playback.seek(tempo_change);
    let backward = playback.play((loop_end - tempo_change) as usize);
    assert_smoothing_matches(
        "backward seek",
        &backward,
        &exported,
        1,
        [1.0, 1.0],
        [0.2, 1.0],
    );
    assert_live_stereo_matches_export("backward seek", &backward, &exported);
    assert_eq!(playback.position, loop_start);

    // A whole lap crosses the meter and the tempo change after a wrap.
    let first_lap = playback.play((loop_end - loop_start) as usize);
    assert_smoothing_matches(
        "first wrap",
        &first_lap,
        &exported,
        0,
        [0.2, 1.0],
        [1.0, 0.2],
    );
    assert_live_stereo_matches_export("lap after first wrap", &first_lap, &exported);
    let second_lap = playback.play(30_000);
    assert_smoothing_matches(
        "second wrap",
        &second_lap,
        &exported,
        0,
        [0.2, 1.0],
        [1.0, 0.2],
    );
    assert_live_stereo_matches_export("start after second wrap", &second_lap, &exported);
    assert_eq!(
        playback
            .controller
            .telemetry()
            .loop_wraps
            .load(Ordering::Acquire),
        2
    );
    // Both wraps start from the same settled state, so laps must also
    // agree inside the settling window that export cannot check.
    if let Some(index) = first_lap
        .iter()
        .zip(&second_lap)
        .position(|(first, second)| first != second)
    {
        panic!(
            "loop laps first diverge {index} frames after the wrap: {:?} then {:?}",
            first_lap[index], second_lap[index]
        );
    }
}

/// The comparison above must see a stale meter or a stale tempo on the
/// very frame where the LFO takes the wrong branch.
#[test]
fn studio_stereo_comparison_pinpoints_stale_meter_and_tempo() {
    let exported = export_stereo_song(stereo_song_map(), &stereo_song_meters());
    let constant_tempo = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    for (label, stale) in [
        ("4/4 kept", export_stereo_song(stereo_song_map(), &[])),
        (
            "120 BPM kept",
            export_stereo_song(constant_tempo, &stereo_song_meters()),
        ),
    ] {
        let stale: Vec<PlacedStereo> = (0_u64..).zip(stale).collect();
        // The middle of the first 3/4 bar, 9,000 frames into a note that
        // both versions start on the same frame.
        assert_eq!(
            first_stereo_divergence(&stale, &exported),
            Some(129_000),
            "{label}"
        );
    }
}

#[test]
fn studio_live_meter_change_updates_modulation_timeline() {
    use daw_core::time::{Tempo, TempoMap};
    use daw_core::{LfoSync, TimeSignature};

    let mut studio = tempo_synced_studio(
        TempoMap::new(Tempo::from_bpm(120.0).unwrap()),
        &[],
        LfoSync::Bar,
    );
    let schedule = studio.compiled_arrangement_schedule();
    let mut graph = studio.compiled_graph_with_live(false).unwrap();
    graph.set_sequencer(daw_engine::ArrangementSequencer::new(&schedule));
    let (mut controller, mut engine) = daw_engine::create_engine(graph);
    controller
        .immediate(daw_engine::EngineCommand::Play)
        .unwrap();
    let mut samples = Vec::with_capacity(44_000);
    let mut buffer = [0.0_f32; 256];
    while samples.len() < 36_000 {
        let take = (36_000 - samples.len()).min(128);
        engine.process_interleaved(&mut buffer[..take * 2], 2);
        samples.extend(buffer[..take * 2].chunks_exact(2).map(|frame| frame[0]));
    }
    studio.project.time_signature = TimeSignature::new(3, 4).unwrap();
    let update = studio.meter_clock_update().unwrap();
    controller.schedule_session_scene(update).unwrap();
    while samples.len() < 44_000 {
        let take = (44_000 - samples.len()).min(128);
        engine.process_interleaved(&mut buffer[..take * 2], 2);
        samples.extend(buffer[..take * 2].chunks_exact(2).map(|frame| frame[0]));
    }
    let level = studio_timeline_rms(&samples, 42_000, 96);
    assert!(
        level < 0.01,
        "live meter change frame 42000: expected muted at 3/4 phase .583, got rms {level:.4} (stale 4/4 phase .438 is audible)"
    );
}

#[test]
fn studio_live_rebuild_keeps_followed_tempo_and_export_keeps_saved_tempo() {
    use daw_core::time::{Tempo, TempoMap};
    use daw_core::{LfoSync, MusicalTime, TimeSignature};
    use daw_engine::session::{SessionLaunch, SessionSceneClockUpdate};

    let rate = 48_000;
    let saved_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    let followed = daw_engine::midi_clock::followed_map(
        &saved_map,
        MusicalTime::from_ticks(960),
        Tempo::from_bpm(60.0).unwrap(),
    )
    .unwrap();
    let mut studio = tempo_synced_studio(saved_map.clone(), &[], LfoSync::Bar);
    {
        let track = &mut studio.project.tracks[0];
        let ClipKind::Midi(midi) = &mut track.clips[0].kind else {
            unreachable!()
        };
        midi.notes.push(MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 72,
            start: MusicalTime::from_ticks(1200),
            duration: MusicalTime::from_ticks(120),
            velocity: 100,
            muted: false,
        });
    }
    studio.view = View::Arrangement;
    studio.playback_view = View::Arrangement;
    let initial_schedule = studio.compiled_arrangement_schedule();
    let mut graph = studio.compiled_graph_with_live(false).unwrap();
    graph.set_sequencer(daw_engine::ArrangementSequencer::new(&initial_schedule));
    let (mut controller, mut engine) = daw_engine::create_engine(graph);
    controller
        .immediate(daw_engine::EngineCommand::Play)
        .unwrap();
    let mut samples = vec![0.0_f32; 60_100];
    let mut buffer = [0.0_f32; 128 * 2];
    let mut rendered = 0usize;
    while rendered < 24_000 {
        let take = (24_000 - rendered).min(128);
        engine.process_interleaved(&mut buffer[..take * 2], 2);
        for (dst, frame) in samples[rendered..rendered + take]
            .iter_mut()
            .zip(buffer[..take * 2].chunks_exact(2))
        {
            *dst = frame[0];
        }
        rendered += take;
    }
    assert_eq!(
        controller.telemetry().project_frame.load(Ordering::Acquire),
        24_000
    );
    let update = SessionSceneClockUpdate::new(
        11,
        24_000,
        960,
        SessionLaunch::new(0),
        &followed,
        rate,
        TimeSignature::default(),
        &[],
    )
    .unwrap()
    .external(None);
    controller.schedule_session_scene(update).unwrap();
    engine.process_interleaved(&mut buffer[..128 * 2], 2);
    for (dst, frame) in samples[rendered..rendered + 128]
        .iter_mut()
        .zip(buffer[..128 * 2].chunks_exact(2))
    {
        *dst = frame[0];
    }
    rendered += 128;
    assert_eq!(
        controller
            .telemetry()
            .external_clock_applied
            .load(Ordering::Acquire),
        11
    );
    studio.adopt_followed_map(followed.clone());

    // Insert an unrelated effect and compile/swap a live replacement.
    studio.project.tracks[0]
        .effects
        .push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
    let LiveReplacement {
        graph: mut replacement,
        schedule,
        loop_frames,
    } = studio.compile_live_replacement().unwrap();
    let followed_note = followed
        .sample_frame_at(MusicalTime::from_ticks(1200), rate)
        .unwrap();
    let saved_note = saved_map
        .sample_frame_at(MusicalTime::from_ticks(1200), rate)
        .unwrap();
    assert_ne!(followed_note, saved_note);
    assert!(
        schedule.events().iter().any(|(frame, action)| {
            *frame == followed_note
                && matches!(
                    action.engine_command(),
                    Some(daw_engine::EngineCommand::NoteOn { note: 72, .. })
                )
        }),
        "replacement schedule must place tick 1200 at followed frame {followed_note}, not saved {saved_note}"
    );
    replacement.set_sequencer(daw_engine::ArrangementSequencer::new(&schedule));
    replacement.set_live_arrangement_loop(loop_frames);
    assert!(controller.replace_graph_live(replacement, 1).is_ok());
    while rendered < samples.len() {
        let take = (samples.len() - rendered).min(128);
        engine.process_interleaved(&mut buffer[..take * 2], 2);
        for (dst, frame) in samples[rendered..rendered + take]
            .iter_mut()
            .zip(buffer[..take * 2].chunks_exact(2))
        {
            *dst = frame[0];
        }
        rendered += take;
    }
    controller.collect_retired();
    let level = studio_timeline_rms(&samples, 60_000, 96);
    assert!(
        level > 0.02,
        "live replacement must keep followed 60 BPM phase .438 audible, got rms {level:.4}"
    );

    // Export still compiles against the saved project map, not the followed map.
    let export_schedule = studio.compiled_arrangement_schedule();
    assert!(
        export_schedule.events().iter().any(|(frame, action)| {
            *frame == saved_note
                && matches!(
                    action.engine_command(),
                    Some(daw_engine::EngineCommand::NoteOn { note: 72, .. })
                )
        }),
        "export schedule must keep saved 120 BPM frame {saved_note}"
    );
    let mut compiled_export = studio.compiled_plugin_export_graph().unwrap();
    compiled_export
        .graph
        .set_sequencer(daw_engine::ArrangementSequencer::new(&export_schedule));
    let exported = render_export_graph(compiled_export.graph, 60_100);
    let export_level = studio_timeline_rms(&exported, 60_000, 96);
    assert!(
        export_level < 0.01,
        "export must keep saved 120 BPM phase .625 muted, got rms {export_level:.4}"
    );

    // Equivalent resident and streamed clips at tick 1920 must both start
    // on the followed map's frame, not saved frame 48,000.
    let saved_audio_start = saved_map
        .sample_frame_at(MusicalTime::from_ticks(1_920), rate)
        .unwrap();
    let followed_audio_start = followed
        .sample_frame_at(MusicalTime::from_ticks(1_920), rate)
        .unwrap();
    assert_eq!(saved_audio_start, 48_000);
    assert_ne!(followed_audio_start, saved_audio_start);
    let dir =
        std::env::temp_dir().join(format!("rusty-followed-tempo-audio-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let wav_path = dir.join("followed-audio.wav");
    {
        let mut wav = hound::WavWriter::create(
            &wav_path,
            hound::WavSpec {
                channels: 2,
                sample_rate: rate,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for _ in 0..120_000 {
            wav.write_sample(8_000_i16).unwrap();
            wav.write_sample(-8_000_i16).unwrap();
        }
        wav.finalize().unwrap();
    }
    let mut audio_outputs = Vec::new();
    for streaming in [false, true] {
        let mut audio_studio = Studio::with_sample_rate(rate);
        audio_studio.project = Project::new("Followed audio", Tempo::from_bpm(120.0).unwrap());
        audio_studio.project.tempo_map = saved_map.clone();
        audio_studio.project.metronome_enabled = false;
        audio_studio.view = View::Arrangement;
        audio_studio.playback_view = View::Arrangement;
        audio_studio.media_loader =
            MediaLoader::new(dir.join(format!("cache-{streaming}")), streaming)
                .with_resident_threshold(0);
        audio_studio.decode_cached(&wav_path).unwrap();
        assert_eq!(
            matches!(
                audio_studio.media[&wav_path].asset.as_ref(),
                AudioAsset::Streamed(_)
            ),
            streaming
        );
        let mut track = Track::new(1, "Audio", TrackKind::Audio);
        track.clips.push(Clip {
            id: 50,
            start: MusicalTime::from_ticks(1_920),
            duration: MusicalTime::from_ticks(480),
            kind: ClipKind::Audio(AudioClip::new(wav_path.clone())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        audio_studio.project.tracks.push(track);
        audio_studio.selected_track = Some(1);
        audio_studio.adopt_followed_map(followed.clone());
        let mut graph = audio_studio.compiled_graph().unwrap();
        let saved_frames: Vec<_> = (saved_audio_start - 8..saved_audio_start + 8)
            .map(|position| {
                let frame = graph.render_frame(position);
                (frame.left.to_bits(), frame.right.to_bits())
            })
            .collect();
        assert!(
            saved_frames.iter().all(|bits| *bits == (0, 0)),
            "streaming={streaming}: tick 1920 must not start on saved frame {saved_audio_start}"
        );
        let followed_frames: Vec<_> = (followed_audio_start - 8..followed_audio_start + 24)
            .map(|position| {
                let frame = graph.render_frame(position);
                (frame.left.to_bits(), frame.right.to_bits())
            })
            .collect();
        let onset = followed_frames
            .iter()
            .position(|bits| *bits != (0, 0))
            .map(|index| followed_audio_start - 8 + index as u64);
        assert_eq!(
            onset,
            Some(followed_audio_start),
            "streaming={streaming}: tick 1920 must start on followed frame {followed_audio_start}"
        );
        audio_outputs.push((saved_frames, followed_frames));
    }
    assert_eq!(
        audio_outputs[0], audio_outputs[1],
        "streamed clip onset/samples must match resident under followed tempo"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn studio_live_rebuild_defers_for_pending_external_clock_and_reconciles() {
    use daw_core::time::{Tempo, TempoMap};
    use daw_core::{LfoSync, MusicalTime};

    let saved_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    let followed = daw_engine::midi_clock::followed_map(
        &saved_map,
        MusicalTime::from_ticks(960),
        Tempo::from_bpm(60.0).unwrap(),
    )
    .unwrap();
    let saved_note = saved_map
        .sample_frame_at(MusicalTime::from_ticks(1200), 48_000)
        .unwrap();
    let followed_note = followed
        .sample_frame_at(MusicalTime::from_ticks(1200), 48_000)
        .unwrap();
    let has_note_at = |schedule: &daw_engine::ArrangementSchedule, frame: u64| {
        schedule.events().iter().any(|(at, action)| {
            *at == frame
                && matches!(
                    action.engine_command(),
                    Some(daw_engine::EngineCommand::NoteOn { note: 72, .. })
                )
        })
    };
    let studio_with_note = || {
        let mut studio = tempo_synced_studio(saved_map.clone(), &[], LfoSync::Bar);
        let track = &mut studio.project.tracks[0];
        let ClipKind::Midi(midi) = &mut track.clips[0].kind else {
            unreachable!()
        };
        midi.notes.push(MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 72,
            start: MusicalTime::from_ticks(1200),
            duration: MusicalTime::from_ticks(120),
            velocity: 100,
            muted: false,
        });
        studio.view = View::Arrangement;
        studio.playback_view = View::Arrangement;
        studio.playing = true;
        studio
    };

    // Pending update not yet observed by the UI: do not compile a stale
    // replacement while the renderer may apply the followed clock.
    let mut studio = studio_with_note();
    studio.external_clock.pending = Some(PendingExternalClock {
        ticket: 11,
        map: followed.clone(),
        schedule: None,
        frame: 35_975,
    });
    studio.project.tracks[0]
        .effects
        .push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
    let compiles = studio.graph_compiles;
    assert!(
        studio.live_rebuild(),
        "pending clock must defer the live rebuild"
    );
    assert!(studio.fx_rebuild_pending);
    assert_eq!(studio.graph_compiles, compiles, "no stale graph compile");
    assert!(!studio.live_swap_pending);

    // Rejection keeps the saved map.
    assert!(!studio.settle_external_clock(0, 11, 0));
    assert!(studio.external_clock.pending.is_none());
    studio.fx_rebuild_pending = false;
    let rejected = studio.compile_live_replacement().unwrap();
    assert!(
        has_note_at(&rejected.schedule, saved_note),
        "rejected clock update must compile against saved map {saved_note}"
    );

    // Acceptance uses the followed map once reconciled.
    studio.external_clock.pending = Some(PendingExternalClock {
        ticket: 12,
        map: followed.clone(),
        schedule: None,
        frame: 35_975,
    });
    assert!(studio.live_rebuild());
    assert!(studio.fx_rebuild_pending);
    assert!(!studio.settle_external_clock(12, 0, 0));
    assert_eq!(studio.external_clock.applied, Some(followed));
    let accepted = studio.compile_live_replacement().unwrap();
    assert!(
        has_note_at(&accepted.schedule, followed_note),
        "accepted clock update must compile against followed map {followed_note}, not saved {saved_note}"
    );
}

#[test]
fn studio_schedule_refresh_defers_for_pending_external_clock_and_uses_confirmed_map() {
    use daw_core::time::{Tempo, TempoMap};
    use daw_core::{LfoSync, MusicalTime};

    let saved_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    let followed = daw_engine::midi_clock::followed_map(
        &saved_map,
        MusicalTime::from_ticks(960),
        Tempo::from_bpm(60.0).unwrap(),
    )
    .unwrap();
    let saved_note = saved_map
        .sample_frame_at(MusicalTime::from_ticks(1200), 48_000)
        .unwrap();
    let followed_note = followed
        .sample_frame_at(MusicalTime::from_ticks(1200), 48_000)
        .unwrap();
    let has_note_at = |schedule: &daw_engine::ArrangementSchedule, frame: u64| {
        schedule.events().iter().any(|(at, action)| {
            *at == frame
                && matches!(
                    action.engine_command(),
                    Some(daw_engine::EngineCommand::NoteOn { note: 72, .. })
                )
        })
    };
    let mut studio = tempo_synced_studio(saved_map, &[], LfoSync::Bar);
    {
        let track = &mut studio.project.tracks[0];
        let ClipKind::Midi(midi) = &mut track.clips[0].kind else {
            unreachable!()
        };
        midi.notes.push(MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 72,
            start: MusicalTime::from_ticks(1200),
            duration: MusicalTime::from_ticks(120),
            velocity: 100,
            muted: false,
        });
    }
    studio.view = View::Arrangement;
    studio.playback_view = View::Arrangement;
    studio.playing = true;
    studio.schedule = studio.compiled_arrangement_schedule();
    assert!(has_note_at(&studio.schedule, saved_note));

    studio.external_clock.pending = Some(PendingExternalClock {
        ticket: 21,
        map: followed.clone(),
        schedule: None,
        frame: 35_975,
    });
    studio.refresh_arrangement_schedule();
    assert!(studio.schedule_refresh_pending);
    assert!(
        has_note_at(&studio.schedule, saved_note),
        "stale schedule kept while pending"
    );

    // Rejection compiles the saved map.
    assert!(!studio.settle_external_clock(0, 21, 0));
    assert!(studio.external_clock.pending.is_none());
    let rejected = studio.compiled_playback_schedule();
    assert!(has_note_at(&rejected, saved_note));

    // Acceptance compiles the confirmed followed map.
    studio.external_clock.pending = Some(PendingExternalClock {
        ticket: 22,
        map: followed.clone(),
        schedule: None,
        frame: 35_975,
    });
    studio.schedule_refresh_pending = false;
    studio.refresh_arrangement_schedule();
    assert!(studio.schedule_refresh_pending);
    assert!(!studio.settle_external_clock(22, 0, 0));
    assert_eq!(studio.external_clock.applied, Some(followed));
    let accepted = studio.compiled_playback_schedule();
    assert!(
        has_note_at(&accepted, followed_note),
        "confirmed schedule must place tick 1200 at followed frame {followed_note}, not saved {saved_note}"
    );
}

#[test]
fn accepted_external_schedule_replaces_the_comparison_cache() {
    use daw_core::time::{Tempo, TempoMap};
    use daw_core::{
        AutomationLane, AutomationPoint, AutomationSegment, AutomationTarget, MusicalTime,
    };

    let saved_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    let followed = daw_engine::midi_clock::followed_map(
        &saved_map,
        MusicalTime::from_ticks(960),
        Tempo::from_bpm(60.0).unwrap(),
    )
    .unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks.clear();
    studio.project.tempo_map = saved_map.clone();
    studio.project.master.automation.clear();
    let mut lane = AutomationLane::new(AutomationTarget::MasterVolume);
    lane.points = vec![
        AutomationPoint {
            time: MusicalTime::ZERO,
            value: 0.5,
            segment: AutomationSegment::Linear,
        },
        AutomationPoint {
            time: MusicalTime::from_ticks(1441),
            value: 0.5,
            segment: AutomationSegment::Linear,
        },
    ];
    studio.project.master.automation.push(lane);
    studio.view = View::Arrangement;
    studio.playback_view = View::Arrangement;
    studio.playing = true;
    let saved_schedule = studio.compiled_arrangement_schedule();
    let saved_endpoint = saved_map
        .sample_frame_at(MusicalTime::from_ticks(1441), 48_000)
        .unwrap();
    let followed_endpoint = followed
        .sample_frame_at(MusicalTime::from_ticks(1441), 48_000)
        .unwrap();
    let edited_endpoint = followed
        .sample_frame_at(MusicalTime::from_ticks(1201), 48_000)
        .unwrap();
    assert_eq!(saved_endpoint, 36_025);
    assert_eq!(followed_endpoint, 48_025);
    assert_eq!(edited_endpoint, saved_endpoint);
    let endpoint = |schedule: &daw_engine::ArrangementSchedule| {
        schedule
            .curves()
            .iter()
            .find_map(|curve| curve.points.last().map(|point| point.0))
            .unwrap()
    };
    assert_eq!(endpoint(&saved_schedule), saved_endpoint);

    studio.adopt_followed_map(followed.clone());
    let projected_schedule = studio.compiled_playback_schedule();
    assert_eq!(endpoint(&projected_schedule), followed_endpoint);
    studio.external_clock.applied = None;
    studio.schedule = saved_schedule;
    studio.external_clock.pending = Some(PendingExternalClock {
        ticket: 31,
        map: followed.clone(),
        schedule: Some(projected_schedule.clone()),
        frame: 0,
    });
    assert!(!studio.settle_external_clock(31, 0, 0));
    assert_eq!(studio.external_clock.applied, Some(followed.clone()));
    assert_eq!(studio.schedule, projected_schedule);
    assert_eq!(endpoint(&studio.schedule), followed_endpoint);

    studio.project.master.automation[0].points[1].time = MusicalTime::from_ticks(1201);
    let edited = studio.compiled_playback_schedule();
    assert_eq!(endpoint(&edited), edited_endpoint);
    assert_ne!(
        edited, studio.schedule,
        "accepted schedule cache must not suppress the edited replacement"
    );
}

#[test]
fn unreachable_external_clock_update_is_rejected_and_pending_edits_drain() {
    use daw_core::time::{Tempo, TempoMap};
    use daw_core::{ArrangementLoop, LfoSync, MusicalTime, TimeSignature};
    use daw_engine::session::{SessionLaunch, SessionSceneClockUpdate};
    use std::sync::atomic::Ordering;

    let saved_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    let followed = daw_engine::midi_clock::followed_map(
        &saved_map,
        MusicalTime::from_ticks(960),
        Tempo::from_bpm(60.0).unwrap(),
    )
    .unwrap();
    let mut studio = tempo_synced_studio(saved_map, &[], LfoSync::Bar);
    studio.view = View::Arrangement;
    studio.playback_view = View::Arrangement;
    studio.playing = true;
    studio.project.arrangement_loop = Some(ArrangementLoop {
        start: MusicalTime::ZERO,
        end: MusicalTime::from_ticks(3840),
        enabled: true,
    });
    studio.display_loop = Some((0, 96_000));
    assert!(!studio.external_update_reachable(98_000, 95_000));
    assert!(studio.external_update_reachable(4_000, 100));

    let schedule = studio.compiled_arrangement_schedule();
    let mut graph = studio.compiled_graph_with_live(false).unwrap();
    graph.set_sequencer(daw_engine::ArrangementSequencer::new(&schedule));
    let (mut controller, mut engine) = daw_engine::create_engine(graph);
    controller
        .immediate(daw_engine::EngineCommand::Play)
        .unwrap();
    controller
        .immediate(daw_engine::EngineCommand::SetArrangementLoop {
            start: 0,
            end: 96_000,
            enabled: true,
        })
        .unwrap();
    let mut buffer = [0.0_f32; 128 * 2];
    let mut rendered = 0usize;
    while rendered < 95_000 {
        let take = (95_000 - rendered).min(128);
        engine.process_interleaved(&mut buffer[..take * 2], 2);
        rendered += take;
    }
    assert_eq!(
        controller.telemetry().project_frame.load(Ordering::Acquire),
        95_000
    );
    let update = SessionSceneClockUpdate::new(
        7,
        98_000,
        3840,
        SessionLaunch::new(0),
        &followed,
        48_000,
        TimeSignature::default(),
        &[],
    )
    .unwrap()
    .external(None);
    controller.schedule_session_scene(update).unwrap();
    studio.external_clock.pending = Some(PendingExternalClock {
        ticket: 7,
        map: followed,
        schedule: None,
        frame: 98_000,
    });
    for _ in 0..20 {
        engine.process_interleaved(&mut buffer, 2);
    }
    let telemetry = controller.telemetry();
    assert_eq!(
        telemetry.external_clock_rejected.load(Ordering::Acquire),
        0,
        "unreachable update must still be waiting before cancellation"
    );
    let now = telemetry.project_frame.load(Ordering::Acquire);
    assert!(
        studio.settle_external_clock(
            telemetry.external_clock_applied.load(Ordering::Acquire),
            telemetry.external_clock_rejected.load(Ordering::Acquire),
            now,
        ),
        "target beyond the loop end must be cancelled"
    );
    controller.cancel_external_clock();
    for _ in 0..4 {
        engine.process_interleaved(&mut buffer, 2);
    }
    assert_eq!(
        telemetry.external_clock_rejected.load(Ordering::Acquire),
        7,
        "cancelled ticket must settle as rejected"
    );
    assert!(!studio.settle_external_clock(
        telemetry.external_clock_applied.load(Ordering::Acquire),
        telemetry.external_clock_rejected.load(Ordering::Acquire),
        telemetry.project_frame.load(Ordering::Acquire),
    ));
    assert!(studio.external_clock.pending.is_none());

    // Both deferred edits drain once the pending ticket settles. Without
    // an audio device, flush clears the flags and the production compile
    // helpers accept the effect edit and the Loop-off edit.
    studio.project.tracks[0]
        .effects
        .push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
    studio.project.arrangement_loop = None;
    studio.fx_rebuild_pending = true;
    studio.schedule_refresh_pending = true;
    studio.playing = false;
    studio.flush_pending_edits(false);
    assert!(!studio.fx_rebuild_pending);
    assert!(!studio.schedule_refresh_pending);
    let replacement = studio.compile_live_replacement().unwrap();
    assert!(replacement.graph.node_keys().len() > 2);
    assert!(studio.playback_loop_frames().is_none());
    let _ = studio.compiled_playback_schedule();
}

#[test]
fn disabled_stepped_knob_ignores_wheel_and_drag_until_reenabled() {
    let ctx = eg_test_context();
    let mut studio = single_effect_studio(BuiltinEffectKind::AutoPan);
    studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
    let output = chain_frame(&ctx, &mut studio, Vec::new());
    let mode = knob_center(&output, "mode");
    for _ in 0..30 {
        let _ = chain_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(mode), wheel_event(-1.0)],
        );
    }
    assert_eq!(
        studio.project.tracks[0].effects[0].beat.auto_pan.mode,
        daw_core::AutoPanMode::Pan,
        "disabled stepped knob ignores wheel input"
    );
    let down = egui::Event::PointerButton {
        pos: mode,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = chain_frame(
        &ctx,
        &mut studio,
        vec![egui::Event::PointerMoved(mode), down],
    );
    let mut pos = mode;
    for _ in 0..30 {
        pos.y += 4.0;
        let _ = chain_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(pos)]);
    }
    assert_eq!(
        studio.project.tracks[0].effects[0].beat.auto_pan.mode,
        daw_core::AutoPanMode::Pan,
        "disabled stepped knob ignores drag input"
    );
    let up = egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = chain_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(pos), up]);
    studio.midi_take = None;
    let _ = chain_frame(&ctx, &mut studio, Vec::new());
    for _ in 0..30 {
        let _ = chain_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(mode), wheel_event(-1.0)],
        );
    }
    assert_eq!(
        studio.project.tracks[0].effects[0].beat.auto_pan.mode,
        daw_core::AutoPanMode::Tremolo,
        "re-enabled stepped knob still accepts sustained wheel input"
    );
}
