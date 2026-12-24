// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

/// Runs one frame of a scroll area holding a single knob, with `events`.
fn knob_frame(
    ctx: &egui::Context,
    value: &mut f32,
    pointer: Pos2,
    events: Vec<egui::Event>,
) -> (Rect, f32) {
    let mut input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0))),
        ..Default::default()
    };
    input.events.push(egui::Event::PointerMoved(pointer));
    // A held Shift shows in the frame's modifiers as well as on the event.
    input.modifiers.shift = events.iter().any(|event| {
        matches!(event,
            egui::Event::MouseWheel { modifiers, .. } if modifiers.shift)
    });
    input.events.extend(events);
    let mut knob = Rect::NOTHING;
    let mut offset = 0.0;
    let _ = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let output = egui::ScrollArea::vertical()
                .id_salt("knob-scroll")
                .show(ui, |ui| {
                    knob = eg_knob(ui, value, 36.0, false).rect;
                    ui.add_space(900.0);
                });
            offset = output.state.offset.y;
        });
    });
    (knob, offset)
}

fn wheel(notches: f32, shift: bool) -> egui::Event {
    egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: Vec2::new(0.0, notches),
        modifiers: egui::Modifiers {
            shift,
            ..Default::default()
        },
    }
}

#[test]
fn mouse_wheel_turns_a_knob_without_scrolling_the_panel() {
    let ctx = eg_test_context();
    let mut value = 0.5;
    let (knob, _) = knob_frame(&ctx, &mut value, Pos2::new(390.0, 290.0), vec![]);
    knob_frame(&ctx, &mut value, knob.center(), vec![]);
    let (_, offset) = knob_frame(&ctx, &mut value, knob.center(), vec![wheel(3.0, false)]);
    for _ in 0..10 {
        knob_frame(&ctx, &mut value, knob.center(), vec![]);
    }
    let (_, settled) = knob_frame(&ctx, &mut value, knob.center(), vec![]);
    assert!(
        (value - (0.5 + 3.0 * EG_KNOB_WHEEL_STEP)).abs() < 1e-4,
        "three notches up: {value}"
    );
    assert_eq!(offset, 0.0);
    assert_eq!(
        settled, 0.0,
        "the wheel over a knob must not scroll the panel"
    );

    knob_frame(&ctx, &mut value, knob.center(), vec![wheel(-2.0, true)]);
    assert!(
        (value - (0.5 + 3.0 * EG_KNOB_WHEEL_STEP - 2.0 * EG_KNOB_WHEEL_FINE)).abs() < 1e-4,
        "shift makes the wheel fine: {value}"
    );

    // Away from the knob the wheel scrolls the panel as before.
    let before = value;
    let away = Pos2::new(20.0, 200.0);
    knob_frame(&ctx, &mut value, away, vec![wheel(-3.0, false)]);
    let mut scrolled = 0.0;
    for _ in 0..20 {
        scrolled = knob_frame(&ctx, &mut value, away, vec![]).1;
    }
    assert_eq!(value, before);
    assert!(
        scrolled > 0.0,
        "panel should scroll when the pointer is not on a knob"
    );
}

/// Wheel events carry their own modifiers, independently of the final frame state.
fn modified_wheel_controls_frame(
    ctx: &egui::Context,
    values: &mut [f32; 2],
    pointer: Pos2,
    wheels: &[(f32, egui::Modifiers)],
    modifiers: egui::Modifiers,
) -> ([Rect; 2], Vec2, f32) {
    modified_wheel_controls_frame_with_remaining(ctx, values, pointer, wheels, modifiers, None)
}

fn modified_wheel_controls_frame_with_remaining(
    ctx: &egui::Context,
    values: &mut [f32; 2],
    pointer: Pos2,
    wheels: &[(f32, egui::Modifiers)],
    modifiers: egui::Modifiers,
    remaining_before: Option<Vec2>,
) -> ([Rect; 2], Vec2, f32) {
    let mut input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0))),
        modifiers,
        ..Default::default()
    };
    input.events.push(egui::Event::PointerMoved(pointer));
    for &(notches, modifiers) in wheels {
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: Vec2::new(0.0, notches),
            modifiers,
        });
    }
    let mut rects = [Rect::NOTHING; 2];
    let mut remaining = Vec2::ZERO;
    let mut zoom = 1.0;
    let _ = ctx.run(input, |ctx| {
        if let Some(raw) = remaining_before {
            // An earlier wheel consumer may change the remaining input while
            // leaving the original event list intact.
            ctx.input_mut(|input| {
                input.raw_scroll_delta = raw;
                input.smooth_scroll_delta = Vec2::ZERO;
            });
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                rects[0] = eg_knob(ui, &mut values[0], 36.0, false).rect;
                rects[1] = eg_fader(
                    ui,
                    &mut values[1],
                    1.5,
                    1.0,
                    Vec2::new(34.0, 160.0),
                    true,
                    EG_EMBER,
                )
                .rect;
            });
        });
        (remaining, zoom) = ctx.input(|i| (i.raw_scroll_delta, i.zoom_delta()));
    });
    (rects, remaining, zoom)
}

#[test]
fn ctrl_or_command_wheel_over_a_control_belongs_to_zoom_not_parameter_editing() {
    let mut violations = Vec::new();
    for modifiers in [egui::Modifiers::CTRL, egui::Modifiers::COMMAND] {
        for control in 0..2 {
            let ctx = eg_test_context();
            let mut values = [0.5, 0.6];
            let (rects, _, _) = modified_wheel_controls_frame(
                &ctx,
                &mut values,
                Pos2::new(390.0, 290.0),
                &[],
                egui::Modifiers::NONE,
            );
            let pointer = rects[control].center();
            modified_wheel_controls_frame(&ctx, &mut values, pointer, &[], modifiers);
            let before = values;
            let (_, remaining, zoom) = modified_wheel_controls_frame(
                &ctx,
                &mut values,
                pointer,
                &[(3.0, modifiers)],
                modifiers,
            );
            assert_ne!(zoom, 1.0, "egui recognizes {modifiers:?} wheel as zoom");
            if values != before || remaining == Vec2::ZERO {
                violations.push(format!(
                    "control {control}, {modifiers:?}: {before:?} -> {values:?}, remaining {remaining:?}, zoom {zoom}"
                ));
            }
        }
    }
    assert!(violations.is_empty(), "{}", violations.join("; "));
}

#[test]
fn ordinary_and_fine_wheel_stay_local_and_clamp_at_control_bounds() {
    let ctx = eg_test_context();
    let mut values = [0.5, 0.6];
    let (rects, _, _) = modified_wheel_controls_frame(
        &ctx,
        &mut values,
        Pos2::new(390.0, 290.0),
        &[],
        egui::Modifiers::NONE,
    );
    for (control, max) in [(0, 1.0), (1, 1.5)] {
        let pointer = rects[control].center();
        modified_wheel_controls_frame(&ctx, &mut values, pointer, &[], egui::Modifiers::NONE);
        let before = values;
        let (_, remaining, _) = modified_wheel_controls_frame(
            &ctx,
            &mut values,
            pointer,
            &[(2.0, egui::Modifiers::NONE)],
            egui::Modifiers::NONE,
        );
        assert_eq!(remaining, Vec2::ZERO);
        assert!((values[control] - before[control] - 2.0 * EG_KNOB_WHEEL_STEP * max).abs() < 1e-4);
        assert_eq!(values[1 - control], before[1 - control]);
        let after = values;
        modified_wheel_controls_frame(
            &ctx,
            &mut values,
            pointer,
            &[(-2.0, egui::Modifiers::SHIFT)],
            egui::Modifiers::SHIFT,
        );
        assert!((values[control] - after[control] + 2.0 * EG_KNOB_WHEEL_FINE * max).abs() < 1e-4);
        assert_eq!(values[1 - control], after[1 - control]);
        modified_wheel_controls_frame(
            &ctx,
            &mut values,
            pointer,
            &[(100.0, egui::Modifiers::NONE)],
            egui::Modifiers::NONE,
        );
        assert_eq!(values[control], max);
        modified_wheel_controls_frame(
            &ctx,
            &mut values,
            pointer,
            &[(-100.0, egui::Modifiers::NONE)],
            egui::Modifiers::NONE,
        );
        assert_eq!(values[control], 0.0);
    }
}

#[test]
fn mixed_zoom_and_fine_wheel_uses_each_events_modifiers() {
    for (control, max) in [(0, 1.0), (1, 1.5)] {
        let ctx = eg_test_context();
        let mut values = [0.5, 0.6];
        let (rects, _, _) = modified_wheel_controls_frame(
            &ctx,
            &mut values,
            Pos2::new(390.0, 290.0),
            &[],
            egui::Modifiers::NONE,
        );
        let pointer = rects[control].center();
        modified_wheel_controls_frame(&ctx, &mut values, pointer, &[], egui::Modifiers::NONE);
        let before = values;
        let (_, remaining, zoom) = modified_wheel_controls_frame(
            &ctx,
            &mut values,
            pointer,
            &[(3.0, egui::Modifiers::CTRL)],
            egui::Modifiers::NONE,
        );
        assert_ne!(zoom, 1.0);
        assert_eq!(values, before, "event Ctrl still owns zoom after release");
        assert_ne!(remaining, Vec2::ZERO);
        // Equal and opposite raw wheel deltas can cancel; one is fine editing,
        // the other zoom. Preserve both, even if the frame ends with Ctrl.
        let (_, remaining, zoom) = modified_wheel_controls_frame(
            &ctx,
            &mut values,
            pointer,
            &[(3.0, egui::Modifiers::SHIFT), (-3.0, egui::Modifiers::CTRL)],
            egui::Modifiers::CTRL,
        );
        assert_ne!(zoom, 1.0);
        assert!(
            (values[control] - before[control] - 3.0 * EG_KNOB_WHEEL_FINE * max).abs() < 1e-4,
            "fine event must not be mixed with zoom: {:?} -> {:?}",
            before,
            values,
        );
        assert_eq!(values[1 - control], before[1 - control]);
        assert_ne!(remaining, Vec2::ZERO, "zoom raw delta is retained");
    }
}

#[test]
fn a_later_control_does_not_resurrect_consumed_wheel_events() {
    let mut violations = Vec::new();
    let plain = [(3.0, egui::Modifiers::NONE)];
    let zoom = [(3.0, egui::Modifiers::CTRL)];
    let mixed = [(3.0, egui::Modifiers::SHIFT), (-3.0, egui::Modifiers::CTRL)];
    for (control, max) in [(0, 1.0), (1, 1.5)] {
        for (case, events, remaining, expected, has_zoom) in [
            (
                "ordinary consumed",
                plain.as_slice(),
                Vec2::ZERO,
                0.0,
                false,
            ),
            (
                "ordinary partial",
                plain.as_slice(),
                Vec2::new(0.0, 40.0),
                EG_KNOB_WHEEL_STEP * max,
                false,
            ),
            ("zoom consumed", zoom.as_slice(), Vec2::ZERO, 0.0, true),
            ("mixed consumed", mixed.as_slice(), Vec2::ZERO, 0.0, true),
        ] {
            let ctx = eg_test_context();
            let mut values = [0.5, 0.6];
            let (rects, _, _) = modified_wheel_controls_frame(
                &ctx,
                &mut values,
                Pos2::new(390.0, 290.0),
                &[],
                egui::Modifiers::NONE,
            );
            let pointer = rects[control].center();
            modified_wheel_controls_frame(&ctx, &mut values, pointer, &[], egui::Modifiers::NONE);
            let before = values;
            let (_, after_raw, zoom_factor) = modified_wheel_controls_frame_with_remaining(
                &ctx,
                &mut values,
                pointer,
                events,
                egui::Modifiers::NONE,
                Some(remaining),
            );
            if has_zoom {
                assert_ne!(zoom_factor, 1.0);
            }
            if (values[control] - before[control] - expected).abs() > 1e-4
                || values[1 - control] != before[1 - control]
                || after_raw != Vec2::ZERO
            {
                violations.push(format!("{case}, control {control}: {before:?} -> {values:?} (expected delta {expected}), remaining {after_raw:?}"));
            }
        }
    }
    assert!(violations.is_empty(), "{}", violations.join("; "));
}

#[test]
fn mixer_wheel_changes_only_the_hovered_track_id_or_master() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    let mut a = Track::new(41, "wheel A", TrackKind::Audio);
    let mut b = Track::new(73, "wheel B", TrackKind::Audio);
    a.volume = 0.3;
    b.volume = 0.6;
    studio.project.tracks = vec![a, b];
    studio.project.master.volume = 0.9;
    studio.mixer_sections_open = false;
    let frame = |studio: &mut Studio,
                 pointer: Pos2,
                 wheel: Option<(egui::MouseWheelUnit, f32, egui::Modifiers)>| {
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..Default::default()
        };
        input.events.push(egui::Event::PointerMoved(pointer));
        if let Some((unit, delta, modifiers)) = wheel {
            input.modifiers = modifiers;
            input.events.push(egui::Event::MouseWheel {
                unit,
                delta: Vec2::new(0.0, delta),
                modifiers,
            });
        }
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.mixer_editor(ui));
        });
        let mut slots: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|clipped| {
                if let egui::Shape::Rect(shape) = &clipped.shape
                    && shape.fill == EG_VOID
                    && (shape.rect.width() - 4.0).abs() < 0.1
                    && shape.rect.height() > 60.0
                    && clipped.clip_rect.contains(shape.rect.center())
                {
                    Some(shape.rect.center())
                } else {
                    None
                }
            })
            .collect();
        slots.sort_by(|a, b| a.x.total_cmp(&b.x));
        assert_eq!(slots.len(), 3, "two track faders and master: {slots:?}");
        slots
    };
    let level = |studio: &Studio, id| {
        studio
            .project
            .tracks
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .volume
    };
    let values = |studio: &Studio| {
        [
            level(studio, 41),
            level(studio, 73),
            studio.project.master.volume,
        ]
    };
    let off = Pos2::new(1200.0, 750.0);
    frame(&mut studio, off, None);
    let slots = frame(&mut studio, off, None);
    frame(&mut studio, slots[0], None);
    frame(
        &mut studio,
        slots[0],
        Some((egui::MouseWheelUnit::Line, 1.0, egui::Modifiers::NONE)),
    );
    let before = values(&studio);
    assert!((before[0] - 0.33).abs() < 1e-4);
    assert_eq!([before[1], before[2]], [0.6, 0.9]);
    frame(
        &mut studio,
        slots[0],
        Some((egui::MouseWheelUnit::Line, 3.0, egui::Modifiers::CTRL)),
    );
    assert_eq!(
        values(&studio),
        before,
        "zoom must not turn a channel level"
    );
    // Reorder real track identities; one point-unit notch changes the newly
    // hovered owner, not the previously occupying strip or the master.
    studio.project.tracks.swap(0, 1);
    frame(&mut studio, off, None);
    let slots = frame(&mut studio, off, None);
    frame(&mut studio, slots[0], None);
    frame(
        &mut studio,
        slots[0],
        Some((egui::MouseWheelUnit::Point, -40.0, egui::Modifiers::NONE)),
    );
    let after = values(&studio);
    assert_eq!(after[0], before[0]);
    assert!((after[1] - 0.57).abs() < 1e-4);
    assert_eq!(after[2], before[2]);
    frame(&mut studio, slots[2], None);
    frame(
        &mut studio,
        slots[2],
        Some((egui::MouseWheelUnit::Line, 1.0, egui::Modifiers::SHIFT)),
    );
    let final_values = values(&studio);
    assert_eq!(&final_values[..2], &after[..2]);
    assert!((final_values[2] - 0.9075).abs() < 1e-4);
}

#[test]
fn knob_and_lit_key_glow_stay_inside_their_boxes() {
    let ctx = eg_test_context();
    let mut knob = Rect::NOTHING;
    let mut key = Rect::NOTHING;
    // A bare area, so the only shapes are the knob's and the key's. A new
    // area is measured on its first frame and painted on the second.
    let mut output = None;
    for _ in 0..2 {
        output = Some(ctx.run(egui::RawInput::default(), |ctx| {
            egui::Area::new(egui::Id::new("glow-boxes"))
                .fixed_pos(Pos2::new(40.0, 40.0))
                .show(ctx, |ui| {
                    let mut value = 1.0;
                    knob = eg_knob_wired(ui, &mut value, 36.0, false, EG_COBALT).rect;
                    ui.add_space(24.0);
                    key = eg_key(
                        ui,
                        "play",
                        Vec2::new(40.0, 32.0),
                        "▶",
                        true,
                        EgKeyStyle::Primary,
                    )
                    .rect;
                });
        }));
    }
    let output = output.expect("two frames ran");
    let mut checked = 0;
    for clipped in &output.shapes {
        let bounds = clipped
            .shape
            .visual_bounding_rect()
            .intersect(clipped.clip_rect);
        if !bounds.is_positive() {
            continue;
        }
        if knob.intersects(bounds) {
            assert!(
                knob.contains_rect(bounds),
                "knob paint {bounds:?} leaves {knob:?}"
            );
            checked += 1;
        } else if key.expand2(Vec2::new(0.0, 2.0)).intersects(bounds) {
            assert!(
                key.expand2(Vec2::new(0.0, 2.0)).contains_rect(bounds),
                "key paint {bounds:?} leaves {key:?}"
            );
            checked += 1;
        }
    }
    assert!(checked > 6, "expected knob and key shapes, saw {checked}");
}

fn fader_frame(
    ctx: &egui::Context,
    value: &mut f32,
    pointer: Pos2,
    events: Vec<egui::Event>,
) -> (Rect, egui::FullOutput) {
    let mut input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0))),
        ..Default::default()
    };
    input.events.push(egui::Event::PointerMoved(pointer));
    input.events.extend(events);
    let mut fader = Rect::NOTHING;
    let output = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            fader = eg_fader(ui, value, 1.5, 1.0, Vec2::new(34.0, 160.0), true, EG_EMBER).rect;
        });
    });
    (fader, output)
}

#[test]
fn fader_takes_the_wheel_resets_to_unity_and_paints_inside_its_slot() {
    let ctx = eg_test_context();
    let mut value = 0.3;
    let (fader, _) = fader_frame(&ctx, &mut value, Pos2::new(390.0, 290.0), vec![]);
    let (_, output) = fader_frame(&ctx, &mut value, fader.center(), vec![]);
    let mut checked = 0;
    for clipped in &output.shapes {
        let bounds = clipped
            .shape
            .visual_bounding_rect()
            .intersect(clipped.clip_rect);
        // The panel's own background covers the whole window: skip it.
        if bounds.is_positive()
            && fader.expand(8.0).intersects(bounds)
            && !bounds.contains_rect(fader.expand(8.0))
        {
            assert!(
                fader.contains_rect(bounds),
                "fader paint {bounds:?} leaves {fader:?}"
            );
            checked += 1;
        }
    }
    assert!(checked > 10, "expected slot, ticks and cap, saw {checked}");

    // An idle frame never rewrites or reports the value.
    let mut odd = 1.31_f32;
    fader_frame(&ctx, &mut odd, Pos2::new(390.0, 290.0), vec![]);
    assert_eq!(odd.to_bits(), 1.31_f32.to_bits());

    fader_frame(&ctx, &mut value, fader.center(), vec![wheel(2.0, false)]);
    assert!(
        (value - (0.3 + 2.0 * EG_KNOB_WHEEL_STEP * 1.5)).abs() < 1e-4,
        "two notches up: {value}"
    );

    let click = |pressed| egui::Event::PointerButton {
        pos: fader.center(),
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    fader_frame(
        &ctx,
        &mut value,
        fader.center(),
        vec![click(true), click(false)],
    );
    fader_frame(
        &ctx,
        &mut value,
        fader.center(),
        vec![click(true), click(false)],
    );
    assert!(
        (value - 1.0).abs() < 1e-4,
        "double-click returns to unity: {value}"
    );

    // Dragging up the whole travel reaches the top of the range.
    let top = Pos2::new(fader.center().x, fader.top() - 40.0);
    fader_frame(
        &ctx,
        &mut value,
        fader.center(),
        vec![egui::Event::PointerButton {
            pos: fader.center(),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        }],
    );
    fader_frame(&ctx, &mut value, top, vec![]);
    fader_frame(&ctx, &mut value, top, vec![]);
    assert!((value - 1.5).abs() < 1e-4, "dragged to the top: {value}");
}

#[test]
fn dot_matrix_display_face_starts_at_26_px() {
    let label = egui::FontFamily::Name(EG_FONT_LABEL.into());
    let display = egui::FontFamily::Name(EG_FONT_DISPLAY.into());
    assert_eq!(eg_display(17.0).family, label);
    assert_eq!(eg_display(22.0).family, label);
    assert_eq!(eg_display(25.9).family, label);
    assert_eq!(eg_display(26.0).family, display);
    assert_eq!(eg_display(28.0).family, display);
}

#[test]
fn thirty_default_track_colours_are_all_different() {
    // Five colours, six shades each: thirty channels, thirty colours.
    let colours: Vec<Color32> = (0..30)
        .map(|i| eg_track_color(TrackKind::Midi, i))
        .collect();
    for (i, a) in colours.iter().enumerate() {
        for (j, b) in colours.iter().enumerate().skip(i + 1) {
            let d = |x: u8, y: u8| (f32::from(x) - f32::from(y)).powi(2);
            let dist = (d(a.r(), b.r()) + d(a.g(), b.g()) + d(a.b(), b.b())).sqrt();
            assert!(dist >= 22.0, "tracks {i} and {j} are too alike ({dist:.0})");
        }
        // Clip names are black on a band of the track colour: keep it readable.
        let lin = |u: u8| {
            let u = f32::from(u) / 255.0;
            if u <= 0.04045 {
                u / 12.92
            } else {
                ((u + 0.055) / 1.055).powf(2.4)
            }
        };
        let lum = 0.2126 * lin(a.r()) + 0.7152 * lin(a.g()) + 0.0722 * lin(a.b());
        assert!(
            lum >= 0.14,
            "track {i} is too dark for black text ({lum:.2})"
        );
    }
    // The first five keep the base colours, and the cycle repeats only at thirty.
    assert_eq!(colours[0], EG_BONE);
    assert_eq!(colours[1], EG_EMBER);
    assert_eq!(colours[3], EG_COBALT);
    assert_eq!(colours[4], EG_EMBER_HI);
    assert_eq!(eg_track_color(TrackKind::Midi, 30), colours[0]);
    // Neighbours always differ, and buses stay ash.
    assert!(colours.windows(2).all(|w| w[0] != w[1]));
    assert_eq!(eg_track_color(TrackKind::Return, 7), EG_ASH);
}

#[test]
fn device_face_controls_are_wired_by_position() {
    assert_eq!(eg_control_color(0), EG_COBALT);
    assert_eq!(eg_control_color(1), EG_AMBER);
    assert_eq!(eg_control_color(2), EG_BONE);
    assert_eq!(eg_control_color(3), EG_EMBER);
    assert_eq!(eg_control_color(4), EG_COBALT);
    let ctx = eg_test_context();
    let mut seen = Vec::new();
    for _ in 0..2 {
        seen.clear();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    for _ in 0..5 {
                        seen.push(eg_next_control_color(ui));
                    }
                });
            });
        });
    }
    assert_eq!(
        seen,
        vec![EG_COBALT, EG_AMBER, EG_BONE, EG_EMBER, EG_COBALT],
        "the count restarts every frame"
    );
}

fn contrast_ratio(a: Color32, b: Color32) -> f64 {
    fn luminance(color: Color32) -> f64 {
        let linear = |channel: u8| {
            let value = f64::from(channel) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
    }
    let a = luminance(a);
    let b = luminance(b);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn library_secondary_text_meets_small_text_contrast() {
    let ctx = eg_test_context();
    let output = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            eg_group_row(ui, "Audio effects", Some(37));
            eg_list_row(ui, EgGlyph::Keys, "Reverb", "FX", true, true);
            eg_list_row(ui, EgGlyph::Circle, "Unavailable", "OFF", false, false);
        });
    });
    let text_color = |label| {
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.galley.job.sections[0].format.color)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing library label {label}"))
    };

    assert!(contrast_ratio(text_color("37"), EG_CARBON) >= 4.5);
    for background in [EG_VOID, EG_CARBON, EG_GRAPHITE] {
        let ratio = contrast_ratio(text_color("FX"), background);
        assert!(ratio >= 4.5, "enabled tag contrast: {ratio:.2}:1");
    }
    assert_eq!(text_color("OFF"), EG_SMOKE);
}

/// Every non-ASCII character in a UI string literal must exist in the
/// body and mono faces, or it draws as an empty box (tofu).
#[test]
fn every_ui_glyph_exists_in_the_interface_fonts() {
    let ctx = eg_test_context();
    let _ = ctx.run(egui::RawInput::default(), |_| {});
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut missing = std::collections::BTreeMap::<char, String>::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.starts_with("studio") || !name.ends_with(".rs") || name.ends_with("_tests.rs") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let source = source.split("#[cfg(test)]\nmod").next().unwrap_or_default();
        for line in source
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
        {
            let code = line.split(" // ").next().unwrap_or_default();
            for (index, literal) in code.split('"').enumerate() {
                // `eg_key` paints a lone "●" itself (record and arm keys).
                if index % 2 == 0 || literal == "●" {
                    continue;
                }
                for c in literal.chars().filter(|c| !c.is_ascii()) {
                    let drawable = ctx.fonts_mut(|fonts| {
                        fonts.has_glyph(&eg_ui(12.0), c) && fonts.has_glyph(&eg_mono(11.0), c)
                    });
                    if !drawable {
                        missing
                            .entry(c)
                            .or_insert_with(|| format!("{name}: {}", literal.trim()));
                    }
                }
            }
        }
    }
    assert!(
        missing.is_empty(),
        "characters without a glyph: {missing:#?}"
    );
}

#[test]
fn compact_counts_fit_a_category_key() {
    assert_eq!(eg_compact_count(0), "00");
    assert_eq!(eg_compact_count(7), "07");
    assert_eq!(eg_compact_count(107), "107");
    assert_eq!(eg_compact_count(1_873), "1.9k");
    assert_eq!(eg_compact_count(11_873), "11k");
}

#[test]
fn a_selected_library_row_is_bracketed_not_filled() {
    let ctx = eg_test_context();
    let output = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            eg_list_row(ui, EgGlyph::Keys, "PNO-1  piano", "DRAG", true, true);
        });
    });
    let shapes: Vec<_> = output.shapes.iter().map(|clipped| &clipped.shape).collect();
    // No row-wide fill: lists stay black, selection is a bracket.
    assert!(!shapes.iter().any(|shape| matches!(shape,
            egui::Shape::Rect(rect) if rect.fill != Color32::TRANSPARENT
                && rect.rect.width() > 100.0 && rect.rect.height() <= 28.0)));
    assert!(shapes.iter().any(|shape| matches!(shape,
            egui::Shape::LineSegment { stroke, .. } if stroke.color == EG_EMBER)));
    // "DRAG" becomes a grip, never text; the code and the description
    // are drawn as two runs.
    let texts: Vec<String> = shapes
        .iter()
        .filter_map(|shape| match shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_string()),
            _ => None,
        })
        .collect();
    assert!(!texts.iter().any(|text| text == "DRAG"), "{texts:?}");
    assert!(
        texts.iter().any(|text| text == "PNO-1") && texts.iter().any(|text| text == "piano"),
        "{texts:?}"
    );
}

#[test]
fn meter_rises_instantly_holds_peak_then_falls() {
    let mut meter = EgMeter::default();
    meter.update(0.8, 1.0 / 60.0);
    assert_eq!(meter.level, 0.8);
    assert_eq!(meter.peak, 0.8);
    // Silence: the bar falls one full scale per 300 ms, the peak holds.
    for _ in 0..6 {
        meter.update(0.0, 1.0 / 60.0);
    }
    assert!(
        (meter.level - (0.8 - 0.1 / 0.3)).abs() < 1e-4,
        "{}",
        meter.level
    );
    assert_eq!(meter.peak, 0.8);
    // After the 1.2 s hold, the peak decays too and both reach zero.
    for _ in 0..120 {
        meter.update(0.0, 1.0 / 60.0);
    }
    assert!(meter.is_idle(), "{meter:?}");
}

#[test]
fn meter_position_maps_dbfs_linearly() {
    assert_eq!(eg_meter_position(0.0), 0.0);
    assert!((eg_meter_position(1.0) - 1.0).abs() < 1e-6);
    // -6 dBFS = 0.5012 amplitude -> 54/60.
    assert!((eg_meter_position(0.501_187) - 0.9).abs() < 1e-3);
    assert!(
        (eg_meter_position(2.0) - 1.0).abs() < 1e-6,
        "clips at full scale"
    );
}

#[test]
fn every_readout_character_has_a_glyph() {
    for ch in "0123456789.:-+/%[]()'ABCDEFGHIJKLMNOPQRSTUVWXYZ".chars() {
        assert!(eg_glyph(ch).iter().any(|row| *row != 0), "{ch}");
    }
    assert_eq!(eg_glyph(' '), [0; 7]);
    assert!((eg_dot_matrix_width("001.1.1", 3.0) - (7.0 * 6.0 - 1.0) * 3.0).abs() < 1e-4);
}

#[test]
fn segment_colours_follow_the_meaning_rules() {
    assert_eq!(eg_segment_color(0.5), EG_EMBER);
    assert_eq!(eg_segment_color(0.85), EG_AMBER);
    assert_eq!(eg_segment_color(0.95), EG_REC);
}

#[test]
fn embedded_fonts_load_and_cover_interface_text() {
    let ctx = egui::Context::default();
    install_ember_grid_fonts(&ctx);
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.label(egui::RichText::new("RUSTY. EQ8").font(eg_display(24.0)));
            ui.label(egui::RichText::new("-6.2 dB · 1/16 · 44.1k").font(eg_mono(12.0)));
        });
    });
    ctx.fonts_mut(|fonts| {
        assert!(fonts.has_glyphs(&eg_display(24.0), "RUSTY EQ8"));
        assert!(fonts.has_glyphs(&eg_mono(12.0), "-6.2 dB 1/16 44.1k"));
        // Note names use '#', which every embedded face covers.
        assert!(fonts.has_glyphs(&eg_ui(12.0), "C#4 D#4"));
        assert!(fonts.has_glyphs(&eg_mono(12.0), "C#4 D#4"));
    });
}
