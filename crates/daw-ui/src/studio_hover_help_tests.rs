// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn text(title: &str, body: &str) -> HelpText {
    HelpText {
        title: title.into(),
        body: body.into(),
    }
}

#[test]
fn store_keeps_latest_hovered_text_and_clears_when_nothing_is_hovered() {
    let mut help = HoverHelp::default();
    assert!(!help.resolve(Some(text("PLAY", "Start playback.")), 1, false, 0.0));
    assert_eq!(help.current, Some(text("PLAY", "Start playback.")));
    // A newer widget replaces it in the same pass it is offered.
    help.resolve(Some(text("STOP", "Stop playback.")), 2, false, 0.1);
    assert_eq!(help.current, Some(text("STOP", "Stop playback.")));
    // Same widget still hovered (egui hid its tooltip after a click): hold.
    help.resolve(None, 2, false, 0.2);
    assert_eq!(help.current, Some(text("STOP", "Stop playback.")));
    // Dragging: hold even though the hover set is empty.
    help.resolve(None, 0, true, 0.3);
    assert_eq!(help.current, Some(text("STOP", "Stop playback.")));
    // Nothing hovered: one settling pass, then cleared.
    assert!(help.resolve(None, 0, false, 0.4));
    assert!(help.current.is_some());
    assert!(!help.resolve(None, 0, false, 0.5));
    assert_eq!(help.current, None);
    assert_eq!(help.changed_at, 0.5);
}

#[test]
fn the_smallest_hovered_widget_wins_and_ties_go_to_the_later_one() {
    let mut slot = None;
    hover_help_offer(
        &mut slot,
        HelpCandidate {
            text: text("LANE", "Lane."),
            area: 5000.0,
        },
    );
    hover_help_offer(
        &mut slot,
        HelpCandidate {
            text: text("CLIP", "Clip."),
            area: 800.0,
        },
    );
    hover_help_offer(
        &mut slot,
        HelpCandidate {
            text: text("PANEL", "Panel."),
            area: 90_000.0,
        },
    );
    assert_eq!(slot.as_ref().map(|c| c.text.title.as_str()), Some("CLIP"));
    hover_help_offer(
        &mut slot,
        HelpCandidate {
            text: text("EDGE", "Edge."),
            area: 800.0,
        },
    );
    assert_eq!(slot.map(|c| c.text.title), Some("EDGE".to_owned()));
}

#[test]
fn mode_round_trips_through_its_config_text() {
    for mode in HoverHelpMode::ALL {
        assert_eq!(
            HoverHelpMode::parse(&format!("{}\n", mode.key())),
            Some(mode)
        );
    }
    assert_eq!(HoverHelpMode::parse("loud"), None);
    assert_eq!(hover_help_width(500.0), Some(HOVER_HELP_MAX_W));
    assert_eq!(hover_help_width(200.4), Some(200.0));
    assert_eq!(hover_help_width(HOVER_HELP_MIN_W - 1.0), None);
}

/// One frame of a small panel: a plain tooltip button, a `.help` button,
/// a button with neither, and the readout slot. Returns the text left in
/// floating tooltip layers and the three button rects.
fn help_frame(
    ctx: &egui::Context,
    studio: &mut Studio,
    pointer: Option<Pos2>,
) -> (String, [Rect; 3]) {
    let events = pointer.map(egui::Event::PointerMoved).into_iter().collect();
    let mut floating = String::new();
    let mut rects = [Rect::NOTHING; 3];
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 300.0))),
            events,
            ..Default::default()
        },
        |ctx| {
            studio.begin_hover_help(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                help_region(ui, ui.max_rect(), "DEVICE");
                rects[0] = ui
                    .button("Plain")
                    .on_hover_text("A plain tooltip sentence.")
                    .rect;
                rects[1] = ui.button("Titled").help("titled", "Explicit help.").rect;
                rects[2] = ui.button("Bare label").rect;
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(300.0, HOVER_HELP_H), Sense::hover());
                studio.hover_help.slot = Some((ui.layer_id(), rect));
            });
            studio.finish_hover_help(ctx);
            for (layer, _) in hover_help_tooltip_layers(ctx) {
                floating.push_str(&hover_help_layer_text(ctx, layer));
            }
        },
    );
    (floating, rects)
}

/// Plain `.on_hover_text` widgets, `.help` widgets and bare buttons all
/// reach the readout, and the floating copy is removed in readout mode.
#[test]
fn plain_tooltips_help_and_labels_reach_the_readout() {
    let ctx = eg_test_context();
    let creation = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut studio = Studio::new(&creation, None);
    let (_, [plain, titled, bare]) = help_frame(&ctx, &mut studio, None);
    assert_eq!(studio.hover_help.current, None);
    // Two passes: egui lays out a brand-new tooltip area invisibly first.
    help_frame(&ctx, &mut studio, Some(plain.center()));
    let (floating, _) = help_frame(&ctx, &mut studio, Some(plain.center()));
    assert_eq!(
        studio.hover_help.current,
        Some(text("DEVICE", "A plain tooltip sentence."))
    );
    assert!(
        floating.is_empty(),
        "readout mode removes the floating tooltip: {floating}"
    );
    // The previous widget's (hidden) tooltip area can cover the next
    // widget for one pass; the readout holds its text through it and
    // asks for the extra pass.
    help_frame(&ctx, &mut studio, Some(titled.center()));
    assert!(studio.hover_help.current.is_some());
    help_frame(&ctx, &mut studio, Some(titled.center()));
    assert_eq!(
        studio.hover_help.current,
        Some(text("TITLED", "Explicit help."))
    );
    help_frame(&ctx, &mut studio, Some(bare.center()));
    help_frame(&ctx, &mut studio, Some(bare.center()));
    assert_eq!(
        studio.hover_help.current,
        Some(text("DEVICE", "Bare label"))
    );
    // Off every widget: cleared within two passes.
    help_frame(&ctx, &mut studio, Some(Pos2::new(700.0, 250.0)));
    help_frame(&ctx, &mut studio, Some(Pos2::new(700.0, 250.0)));
    assert_eq!(studio.hover_help.current, None);
    // Classic tooltip mode keeps egui's floating tooltip.
    studio.hover_help.set_mode(HoverHelpMode::Tooltips);
    for _ in 0..3 {
        help_frame(&ctx, &mut studio, Some(plain.center()));
    }
    assert!(studio.hover_help.slot.is_none() || !studio.hover_help.mode.shows_readout());
}

/// The readout sits between the tempo LCD and the scope, never overlaps
/// either, keeps the scope's height, and gives way before anything else.
#[test]
fn readout_fits_the_top_bar_from_1280_px_up_and_hides_when_too_narrow() {
    let ctx = eg_test_context();
    let creation = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut studio = Studio::new(&creation, None);
    let mut widths = Vec::new();
    for width in [1280.0, 1366.0, 1540.0, 1920.0, 1100.0, 1499.0, 1500.0] {
        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0))),
                    ..Default::default()
                },
                |ctx| {
                    studio.begin_hover_help(ctx);
                    studio.studio_transport(ctx);
                    studio.finish_hover_help(ctx);
                },
            );
        }
        let scope = studio.top_bar_scope_rect;
        assert!(
            scope.right() <= width,
            "{width}: scope {scope:?} off screen"
        );
        assert!(
            studio.top_bar_left_end < scope.left(),
            "{width}: left controls run into the scope"
        );
        match studio.hover_help.slot {
            Some((_, readout)) => {
                assert!(
                    readout.left() >= studio.top_bar_left_end,
                    "{width}: readout {readout:?} overlaps the LCDs"
                );
                assert!(
                    readout.right() < scope.left(),
                    "{width}: readout {readout:?} overlaps the scope {scope:?}"
                );
                assert_eq!(readout.height(), scope.height());
                assert!((readout.center().y - scope.center().y).abs() < 0.5);
                assert!((HOVER_HELP_MIN_W..=HOVER_HELP_MAX_W).contains(&readout.width()));
                widths.push((width, readout.width()));
            }
            None => widths.push((width, 0.0)),
        }
    }
    // Shown at 1280 and wider; it grows with the window up to its cap.
    assert!(
        widths
            .iter()
            .filter(|(w, _)| *w >= 1280.0)
            .all(|(_, r)| *r >= HOVER_HELP_MIN_W),
        "{widths:?}"
    );
    assert!(
        widths[2].1 >= 230.0,
        "readout at 1540 px is only {:?}",
        widths[2]
    );
    assert_eq!(widths[3].1, HOVER_HELP_MAX_W);
    // Too narrow for a useful readout: hidden, and nothing overlaps.
    assert_eq!(widths[4].1, 0.0, "{widths:?}");
}

/// The top bar's output meter is two ladders, labelled L and R, and its
/// help names both channels.
#[test]
fn top_bar_meter_shows_left_and_right() {
    let ctx = eg_test_context();
    let creation = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut studio = Studio::new(&creation, None);
    let frame = |studio: &mut Studio, pointer: Option<Pos2>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 900.0))),
                events: pointer.map(egui::Event::PointerMoved).into_iter().collect(),
                ..Default::default()
            },
            |ctx| {
                studio.begin_hover_help(ctx);
                studio.studio_transport(ctx);
                studio.finish_hover_help(ctx);
            },
        )
    };
    frame(&mut studio, None);
    let output = frame(&mut studio, None);
    let meter = studio.top_bar_meter_rect;
    assert!(meter.is_positive(), "meter shown at 1280 px");
    assert!(
        meter.left() >= studio.top_bar_scope_rect.right(),
        "meter sits right of the scope"
    );
    let letters: Vec<String> = output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if meter.expand(2.0).contains(text.pos) => {
                Some(text.galley.text().to_owned())
            }
            _ => None,
        })
        .filter(|text| text == "L" || text == "R")
        .collect();
    assert_eq!(letters, ["L", "R"]);
    for _ in 0..3 {
        frame(&mut studio, Some(meter.center()));
    }
    assert_eq!(
        studio.hover_help.current,
        Some(text(
            "OUTPUT PEAK",
            "master output peak, left and right: silent."
        ))
    );
    assert_eq!(
        master_peak_help(0.5, 0.25),
        "master output peak, left and right: l -6.0 dBFS, r -12.0 dBFS."
    );
    assert_eq!(
        master_peak_help(0.5, 0.0),
        "master output peak, left and right: l -6.0 dBFS, r silent."
    );
    // Without a driver both meters stay idle and the scope is flat.
    assert!(studio.meters.master_idle());
    assert!(studio.meters.scope().is_empty());
    studio.meters.master_right_mut().update(0.7, 0.016);
    assert_eq!(studio.meters.master_mono(), studio.meters.master().1);
}
