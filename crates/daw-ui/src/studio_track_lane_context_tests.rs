// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn top_bar_frame(ctx: &egui::Context, studio: &mut Studio, events: Vec<egui::Event>) {
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 900.0))),
            events,
            ..Default::default()
        },
        |ctx| studio.studio_transport(ctx),
    );
}

#[test]
fn clock_and_position_fit_at_each_transport_width() {
    for width in [
        980.0, 1280.0, 1459.0, 1460.0, 1499.0, 1500.0, 1639.0, 1640.0, 1920.0,
    ] {
        let metrics = TopBarMetrics::for_width(width);
        let lcd = Rect::from_min_size(
            Pos2::ZERO,
            Vec2::new(metrics.position_lcd, metrics.position_lcd_height),
        );
        let [position_column, time_column] = TopBarMetrics::readout_columns(lcd);
        let clock_pitch = metrics.readouts(lcd, "001.1.1", "00:00.00")[1].1;
        for (position, clock) in [
            ("001.1.1", "00:00.00"),
            ("030.4.4", "00:59.99"),
            ("031.1.1", "01:00.00"),
            ("3000.16.4", "99:59.99"),
            ("3001.1.1", "100:00.00"),
            ("1024.16.4", "125:59.99"),
            ("-04", "125:59.99"),
            ("18446744073709551615.16.4", "6405119470038:02.32"),
        ] {
            let [(p, pp), (c, cp)] = metrics.readouts(lcd, position, clock);
            let dots = |origin, text, pitch| {
                Rect::from_min_size(
                    origin,
                    Vec2::new(eg_dot_matrix_width(text, pitch), 7.0 * pitch),
                )
            };
            let bars = dots(p, position, pp);
            let elapsed = dots(c, clock, cp);
            assert!(lcd.shrink(2.0).contains_rect(bars) && lcd.shrink(2.0).contains_rect(elapsed));
            assert!(bars.right() + 5.0 < elapsed.left());
            assert!((bars.center().x - position_column.center().x).abs() < 0.001);
            assert!((elapsed.center().x - time_column.center().x).abs() < 0.001);
            assert!((bars.bottom() - elapsed.bottom()).abs() < 0.001);
            if clock.len() <= 9 {
                assert_eq!(cp, clock_pitch, "{width}: {position} / {clock}");
            }
        }
    }
}

#[test]
fn session_playback_keeps_output_clear_of_grid_controls() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Session;
    studio.playback_view = View::Session;
    studio.playing = true;
    studio.dirty = true;
    studio.project.name = "Long MiXeD project name for the Session toolbar".into();
    studio.project.tracks = vec![Track::new(73, "Keys", TrackKind::Midi)];
    studio.selected_track = Some(73);
    for width in [1280.0, 1499.0, 1500.0, 1526.0, 1540.0, 1920.0] {
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 800.0))),
            ..Default::default()
        };
        // TopBottomPanel learns the toolbar height on the first frame.
        let _ = ctx.run(input(), |ctx| studio.studio_transport(ctx));
        let output = ctx.run(input(), |ctx| studio.studio_transport(ctx));
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => {
                    Some((text.galley.text(), text.visual_bounding_rect()))
                }
                _ => None,
            })
            .collect();
        let label = |name| {
            labels
                .iter()
                .find(|(text, _)| text.trim() == name)
                .unwrap_or_else(|| panic!("{width}: missing {name}: {labels:?}"))
                .1
        };
        let adapt = label("ADAPT");
        let output = label("OUTPUT");
        assert!(
            adapt.right() + EG_GRID < output.left(),
            "{width}: ADAPT {adapt:?} runs into OUTPUT {output:?}"
        );
        if width <= 1500.0 {
            assert!(label("back to arrangement").bottom() < adapt.top());
        }
    }
}

#[test]
fn overdub_key_toggles_for_the_selected_midi_track() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks = vec![Track::new(73, "Keys", TrackKind::Midi)];
    studio.selected_track = Some(73);
    top_bar_frame(&ctx, &mut studio, vec![]);
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 900.0))),
            ..Default::default()
        },
        |ctx| studio.studio_transport(ctx),
    );
    let key = output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::epaint::Shape::Text(t) if t.galley.text() == "OVR" => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .expect("OVR must be visible on a MIDI track");
    assert!(!studio.midi_overdub);
    top_bar_click(&ctx, &mut studio, key);
    assert!(studio.midi_overdub);
    top_bar_click(&ctx, &mut studio, key);
    assert!(!studio.midi_overdub);
}

#[test]
fn count_in_cycles_four_states_and_punch_creates_its_own_bracket() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    let run = |studio: &mut Studio, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 900.0))),
                events,
                ..Default::default()
            },
            |ctx| studio.studio_transport(ctx),
        )
    };
    let click = |studio: &mut Studio, at: Pos2| {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        run(studio, vec![egui::Event::PointerMoved(at), button(true)]);
        run(studio, vec![button(false)]);
        // A key paints its label before its click handler runs, so one
        // more frame shows the new state.
        run(studio, vec![])
    };
    let center = |output: &egui::FullOutput, find: &dyn Fn(&str) -> bool| {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if find(text.galley.text()) => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| {
                panic!(
                    "no label matched. labels: {:?}",
                    output
                        .shapes
                        .iter()
                        .filter_map(|shape| match &shape.shape {
                            egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                )
            })
    };
    let count = |output: &egui::FullOutput| center(output, &|label| label.starts_with("COUNT"));
    let first = run(&mut studio, vec![]);
    // The count key always spells COUNT in full: no abbreviation.
    let count_label = |output: &egui::FullOutput| {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text().starts_with("COUNT") => {
                    Some(text.galley.text().to_owned())
                }
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(count_label(&first), "COUNT");
    assert!(!first.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::epaint::Shape::Text(text) if text.galley.text().starts_with("CNT"))));
    let mut output = first;
    for bars in [1, 2, 4, 0] {
        output = click(&mut studio, count(&output));
        assert_eq!(studio.project.count_in_bars, bars);
        let expected = if bars == 0 {
            "COUNT".to_owned()
        } else {
            format!("COUNT {bars}")
        };
        assert_eq!(count_label(&output), expected);
    }
    let punch = center(&output, &|label| label == "PUNCH");
    let punch_output = click(&mut studio, punch);
    let range = studio.project.punch_range.unwrap();
    assert!(range.active());
    assert_eq!(range.end.ticks() - range.start.ticks(), studio.bar_ticks());
    assert!(studio.project.arrangement_loop.is_none());
    assert!(
        punch_output
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape,
            egui::epaint::Shape::Text(text) if text.galley.text() == "PUNCH"))
    );
    click(&mut studio, punch);
    assert!(!studio.project.punch_range.unwrap().enabled);
}

#[test]
fn count_and_auto_are_adjacent_with_full_labels_at_every_width() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    for width in [
        980.0_f32, 1280.0, 1459.0, 1460.0, 1499.0, 1500.0, 1639.0, 1640.0, 1920.0,
    ] {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.count_in_bars = 4;
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0))),
            ..Default::default()
        };
        // TopBottomPanel learns the toolbar height on the first frame.
        let _ = ctx.run(input(), |ctx| studio.studio_transport(ctx));
        let output = ctx.run(input(), |ctx| studio.studio_transport(ctx));
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => {
                    Some((text.galley.text().to_owned(), text.visual_bounding_rect()))
                }
                _ => None,
            })
            .collect();
        let label = |name: &str| {
            labels
                .iter()
                .find(|(text, _)| text == name)
                .unwrap_or_else(|| panic!("{width}: missing {name}: {labels:?}"))
                .1
        };
        let count = label("COUNT 4");
        let auto = label("AUTO");
        let metrics = TopBarMetrics::for_width(width);
        // The full label sits inside its key, clear of the LED corner,
        // and AUTO starts after it on the same row.
        assert!(
            count.width() + 12.0 <= metrics.count_key,
            "{width}: COUNT 4 {count:?} does not fit a {} px key",
            metrics.count_key
        );
        assert!(count.right() < auto.left(), "{width}: COUNT runs into AUTO");
        assert!(
            (count.center().y - auto.center().y).abs() < 0.5,
            "{width}: AUTO is not beside COUNT"
        );
        let punch = label("PUNCH");
        let click = label("CLICK");
        assert!(
            punch.top() > count.bottom(),
            "{width}: PUNCH is not below COUNT"
        );
        assert!(
            (punch.center().y - click.center().y).abs() < 0.5,
            "{width}: PUNCH and CLICK rows differ"
        );
        assert!(
            punch.right() < click.left(),
            "{width}: PUNCH runs into CLICK"
        );
        // Session keeps the Loop key on the same row, after AUTO.
        studio.view = View::Session;
        let _ = ctx.run(input(), |ctx| studio.studio_transport(ctx));
        let session = ctx.run(input(), |ctx| studio.studio_transport(ctx));
        let names: Vec<_> = session
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => {
                    Some((text.galley.text().to_owned(), text.visual_bounding_rect()))
                }
                _ => None,
            })
            .collect();
        let find = |name: &str| {
            names
                .iter()
                .find(|(text, _)| text == name)
                .unwrap_or_else(|| panic!("{width}: Session missing {name}: {names:?}"))
                .1
        };
        let (session_count, session_auto, session_loop) =
            (find("COUNT 4"), find("AUTO"), find("⟲"));
        assert!(
            session_count.right() < session_auto.left()
                && session_auto.right() < session_loop.left(),
            "{width}: Session COUNT/AUTO/Loop overlap"
        );
        // The loop glyph uses the interface face, so compare the rows by
        // vertical overlap rather than an identical text-box center.
        assert!(
            session_count.top() < session_loop.bottom()
                && session_loop.top() < session_count.bottom(),
            "{width}: Session Loop left the COUNT row: count {session_count:?} loop {session_loop:?}"
        );
    }
}

#[test]
fn toolbar_neighbours_keep_their_hit_regions() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = Studio::with_sample_rate(48_000);
    let run = |studio: &mut Studio, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 900.0))),
                events,
                ..Default::default()
            },
            |ctx| studio.studio_transport(ctx),
        )
    };
    let click = |studio: &mut Studio, at: Pos2| {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        run(studio, vec![egui::Event::PointerMoved(at), button(true)]);
        run(studio, vec![button(false)]);
        run(studio, vec![])
    };
    let center = |output: &egui::FullOutput, name: &str| {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == name => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {name}"))
    };
    // The first frame only sizes the toolbar panel.
    let _ = run(&mut studio, vec![]);
    let output = run(&mut studio, vec![]);
    // Transport keys keep their own hit regions to the left of COUNT.
    let play = center(&output, "▶");
    let stop = center(&output, "■");
    let count = center(&output, "COUNT");
    assert!(stop.x < play.x && play.x < count.x);
    assert!((play.y - stop.y).abs() < 0.5);
    // Metronome and automation keys still toggle.
    let metronome = studio.project.metronome_enabled;
    let output = click(&mut studio, center(&output, "CLICK"));
    assert_ne!(studio.project.metronome_enabled, metronome);
    let armed = studio.automation_armed;
    let _ = click(&mut studio, center(&output, "AUTO"));
    assert_ne!(studio.automation_armed, armed);
    // The Session Loop key still sets and clears the bracket.
    studio.view = View::Session;
    let _ = run(&mut studio, vec![]);
    let output = run(&mut studio, vec![]);
    let output = click(&mut studio, center(&output, "⟲"));
    assert!(
        studio
            .project
            .arrangement_loop
            .is_some_and(|range| range.active())
    );
    let _ = click(&mut studio, center(&output, "⟲"));
    assert!(!studio.project.arrangement_loop.unwrap().active());
}

#[test]
fn count_stays_full_at_high_dpi_and_auto_works_while_recording() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.count_in_bars = 4;
    ctx.set_pixels_per_point(2.0);
    let run = |studio: &mut Studio, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(980.0, 900.0))),
                events,
                ..Default::default()
            },
            |ctx| studio.studio_transport(ctx),
        )
    };
    let click = |studio: &mut Studio, at: Pos2| {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        run(studio, vec![egui::Event::PointerMoved(at), button(true)]);
        run(studio, vec![button(false)]);
        // A key paints its label before its click handler runs, so one
        // more frame shows the new state.
        run(studio, vec![])
    };
    let _ = run(&mut studio, vec![]);
    let output = run(&mut studio, vec![]);
    let labels: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => {
                Some((text.galley.text().to_owned(), text.visual_bounding_rect()))
            }
            _ => None,
        })
        .collect();
    let label = |name: &str| {
        labels
            .iter()
            .find(|(text, _)| text == name)
            .unwrap_or_else(|| panic!("2x: missing {name}: {labels:?}"))
            .1
    };
    let count = label("COUNT 4");
    assert!(count.width() + 12.0 <= TopBarMetrics::for_width(980.0).count_key);
    // While a take records COUNT is disabled but AUTO stays usable.
    studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
    studio.automation_armed = false;
    let output = run(&mut studio, vec![]);
    let find = |output: &egui::FullOutput, find: &dyn Fn(&str) -> bool| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if find(text.galley.text()) => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
    };
    let auto = find(&output, &|label| label == "AUTO").expect("AUTO stays visible during a take");
    let count_before = studio.project.count_in_bars;
    click(&mut studio, auto);
    assert!(
        studio.automation_armed,
        "AUTO is still actionable during a take"
    );
    let output = run(&mut studio, vec![]);
    let count = find(&output, &|label| label.starts_with("COUNT")).unwrap();
    click(&mut studio, count);
    assert_eq!(
        studio.project.count_in_bars, count_before,
        "COUNT is disabled during a take"
    );
}

#[test]
fn midi_capture_button_inserts_an_editable_clip() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks = vec![Track::new(73, "Keys", TrackKind::Midi)];
    studio.selected_track = Some(73);
    studio.sync_live_midi();
    let mut router = LiveMidiRouter::new(studio.midi_live.clone());
    let time = live_clock_ns();
    router.route(
        MidiInputEvent::NoteOn {
            channel: 0,
            note: 69,
            velocity: 100,
        },
        time,
    );
    router.route(
        MidiInputEvent::NoteOff {
            channel: 0,
            note: 69,
        },
        time,
    );
    top_bar_frame(&ctx, &mut studio, vec![]);
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 900.0))),
            ..Default::default()
        },
        |ctx| studio.studio_transport(ctx),
    );
    let key = output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::epaint::Shape::Text(t) if t.galley.text() == "CAPTURE" => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .expect("Capture must be visible on a MIDI track");
    top_bar_click(&ctx, &mut studio, key);
    assert_eq!(studio.project.tracks[0].clips.len(), 1);
}

fn top_bar_click(ctx: &egui::Context, studio: &mut Studio, at: Pos2) {
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    top_bar_frame(
        ctx,
        studio,
        vec![egui::Event::PointerMoved(at), button(true)],
    );
    top_bar_frame(ctx, studio, vec![button(false)]);
}

#[test]
fn top_bar_keeps_settings_without_a_help_button() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = Studio::with_sample_rate(44_100);
    top_bar_frame(&ctx, &mut studio, vec![]);
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 900.0))),
            ..Default::default()
        },
        |ctx| studio.studio_transport(ctx),
    );
    let labels: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        })
        .collect();
    for key in [
        "FILE", "EDIT", "VIEW", "PLUGINS", "SETTINGS", "+ AUDIO", "+ MIDI", "+ GROUP",
    ] {
        assert!(labels.contains(&key), "{key} missing: {labels:?}");
    }
    assert!(
        !labels
            .iter()
            .any(|label| label.eq_ignore_ascii_case("Help"))
    );
}

#[test]
fn arrangement_header_places_the_only_loop_after_fit_and_follow() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = Studio::with_sample_rate(44_100);
    let frame = |studio: &mut Studio, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                studio.studio_transport(ctx);
                egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
            },
        )
    };
    frame(&mut studio, vec![]);
    let output = frame(&mut studio, vec![]);
    let labels = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => {
                Some((text.galley.text(), text.visual_bounding_rect().center()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let positions = |name| {
        labels
            .iter()
            .filter_map(|(label, center)| (*label == name).then_some(*center))
            .collect::<Vec<_>>()
    };
    assert_eq!(positions("ZOOM").len(), 1);
    assert!(positions("SNAP").len() <= 1);
    assert!(positions("⟲").is_empty());
    assert!(positions("CLICK RULER OR LANE TO SEEK").is_empty());
    let [loop_key]: [Pos2; 1] = positions("LOOP")
        .try_into()
        .expect("one Arrangement Loop key");
    let follow = positions("FOLLOW")[0];
    assert!(positions("FIT")[0].x < follow.x && follow.x < loop_key.x);
    assert!((follow.y - loop_key.y).abs() < 1.0);
    let button = |pressed| egui::Event::PointerButton {
        pos: loop_key,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &mut studio,
        vec![egui::Event::PointerMoved(loop_key), button(true)],
    );
    frame(&mut studio, vec![button(false)]);
    let before = studio
        .project
        .arrangement_loop
        .expect("the pointer creates the bracket");
    assert!(before.active());
    let _ = ctx.run(
        egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::L,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| studio.editor_shortcuts(ctx),
    );
    let after = studio
        .project
        .arrangement_loop
        .expect("L preserves the bracket");
    assert!(!after.enabled);
    assert_eq!((after.start, after.end), (before.start, before.end));
    studio.view = View::Session;
    let session = ctx.run(egui::RawInput::default(), |ctx| {
        studio.studio_transport(ctx)
    });
    assert!(
        session.shapes.iter().any(|shape| matches!(
            &shape.shape, egui::epaint::Shape::Text(text) if text.galley.text() == "⟲"
        )),
        "the Session transport keeps the Loop key"
    );
}

fn time_signature_control_position(ctx: &egui::Context, studio: &mut Studio, label: &str) -> Pos2 {
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 900.0))),
            ..Default::default()
        },
        |ctx| studio.studio_transport(ctx),
    );
    output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                let center = text.visual_bounding_rect().center();
                clipped.clip_rect.contains(center).then_some(center)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("the transport shows {label}"))
}

#[test]
fn time_signature_picker_selects_opening_meter_and_preserves_later_changes() {
    let ctx = eg_test_context();
    let creation = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut studio = Studio::new(&creation, None);
    let later = (4, TimeSignature::new(5, 4).unwrap());
    studio.project.meter_changes.push(later);
    let nothing = EditorSelection::default();
    studio
        .history
        .observe(&mut studio.project, nothing.clone(), false);

    top_bar_frame(&ctx, &mut studio, vec![]);
    let picker = ctx
        .read_response(egui::Id::new("time_signature_picker"))
        .expect("the transport has a single time signature picker")
        .rect;
    assert!(
        ctx.read_response(egui::Id::new(("time_signature_lcd", "beats_per_bar")))
            .is_none(),
        "the split controls are hidden by default"
    );
    top_bar_click(&ctx, &mut studio, picker.center());
    let option = time_signature_control_position(&ctx, &mut studio, "6/8");
    top_bar_click(&ctx, &mut studio, option);
    assert_eq!(
        studio.opening_time_signature(),
        TimeSignature::new(6, 8).unwrap()
    );
    assert_eq!(studio.project.meter_changes, vec![later]);

    studio
        .history
        .observe(&mut studio.project, nothing.clone(), false);
    studio.history.undo(&mut studio.project, nothing);
    assert_eq!(studio.opening_time_signature(), TimeSignature::default());
    assert_eq!(studio.project.meter_changes, vec![later]);

    studio.view = View::Session;
    top_bar_frame(&ctx, &mut studio, vec![]);
    let picker = ctx
        .read_response(egui::Id::new("time_signature_picker"))
        .expect("the picker is also available in Session")
        .rect;
    top_bar_click(&ctx, &mut studio, picker.center());
    let list_row = time_signature_control_position(&ctx, &mut studio, "1/32");
    top_bar_frame(
        &ctx,
        &mut studio,
        vec![
            egui::Event::PointerMoved(list_row),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -1800.0),
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    for _ in 0..24 {
        top_bar_frame(&ctx, &mut studio, vec![]);
    }
    let last = time_signature_control_position(&ctx, &mut studio, "32/32");
    top_bar_click(&ctx, &mut studio, last);
    assert_eq!(
        studio.opening_time_signature(),
        TimeSignature::new(32, 32).unwrap()
    );
    assert_eq!(studio.project.meter_changes, vec![later]);
}

#[test]
fn time_signature_controls_change_numerator_and_denominator_independently() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let creation = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut studio = Studio::new(&creation, None);
    let nothing = EditorSelection::default();
    studio
        .history
        .observe(&mut studio.project, nothing.clone(), false);
    top_bar_frame(&ctx, &mut studio, vec![]);
    let view = time_signature_control_position(&ctx, &mut studio, "VIEW");
    top_bar_click(&ctx, &mut studio, view);
    let split = time_signature_control_position(&ctx, &mut studio, "split time signature controls");
    top_bar_click(&ctx, &mut studio, split);
    // Let the toolbar settle at its expanded height before reading the hit rects.
    top_bar_frame(&ctx, &mut studio, vec![]);
    top_bar_frame(&ctx, &mut studio, vec![]);
    let lcd = |row: &str| {
        ctx.read_response(egui::Id::new(("time_signature_lcd", row)))
            .unwrap()
            .rect
    };
    let (beats, value) = (lcd("beats_per_bar"), lcd("beat_value"));
    assert!(
        beats.bottom() <= value.top(),
        "BEATS/BAR {beats:?} must sit above BEAT VALUE {value:?}"
    );
    let picker = ctx
        .read_response(egui::Id::new("time_signature_picker"))
        .unwrap()
        .rect;
    assert!(
        value.bottom() <= picker.top(),
        "the picker {picker:?} must sit below BEATS/BAR {beats:?} and BEAT VALUE {value:?}"
    );
    // Up key of the BEATS/BAR row: 4/4 -> 5/4, beat value untouched.
    let up = |lcd: Rect| Pos2::new(lcd.right() + 3.0 + 16.0 + 2.0 + 8.0, lcd.center().y);
    let down = |lcd: Rect| Pos2::new(lcd.right() + 3.0 + 8.0, lcd.center().y);
    top_bar_click(&ctx, &mut studio, up(beats));
    assert_eq!(
        studio.project.time_signature,
        TimeSignature::new(5, 4).unwrap()
    );
    studio
        .history
        .observe(&mut studio.project, nothing.clone(), false);
    // Drag up on the BEAT VALUE readout by two steps: 1/4 -> 1/16.
    let press = |pressed| egui::Event::PointerButton {
        pos: value.center(),
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    top_bar_frame(
        &ctx,
        &mut studio,
        vec![egui::Event::PointerMoved(value.center()), press(true)],
    );
    for step in 1..=4 {
        top_bar_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(
                value.center() - Vec2::new(0.0, 8.5 * step as f32),
            )],
        );
    }
    top_bar_frame(&ctx, &mut studio, vec![press(false)]);
    assert_eq!(
        studio.project.time_signature,
        TimeSignature::new(5, 16).unwrap()
    );
    studio
        .history
        .observe(&mut studio.project, nothing.clone(), false);
    // Down key of BEAT VALUE: 1/16 -> 1/8; numerator stays 5.
    top_bar_click(&ctx, &mut studio, down(value));
    assert_eq!(
        studio.project.time_signature,
        TimeSignature::new(5, 8).unwrap()
    );
    studio
        .history
        .observe(&mut studio.project, nothing.clone(), false);
    // Each change is one undo step.
    studio.history.undo(&mut studio.project, nothing.clone());
    assert_eq!(
        studio.project.time_signature,
        TimeSignature::new(5, 16).unwrap()
    );
    studio.history.undo(&mut studio.project, nothing.clone());
    assert_eq!(
        studio.project.time_signature,
        TimeSignature::new(5, 4).unwrap()
    );
    studio.history.undo(&mut studio.project, nothing);
    assert_eq!(
        studio.project.time_signature,
        TimeSignature::new(4, 4).unwrap()
    );
    // Ranges: 1..=16 beats, beat values from the list.
    assert_eq!(step_beats_per_bar(16, 1), 16);
    assert_eq!(step_beats_per_bar(1, -1), 1);
    assert_eq!(
        step_beats_per_bar(20, 1),
        20,
        "an imported 20/8 never jumps down on up"
    );
    assert_eq!(step_beats_per_bar(20, -1), 19);
    assert_eq!(step_beat_value(16, 1), 16);
    assert_eq!(step_beat_value(1, -1), 1);
    assert_eq!(step_beat_value(4, 1), 8);
    assert_eq!(step_beat_value(32, -1), 16);
    assert_eq!(step_beat_value(32, 1), 32);
}

#[test]
fn tempo_lcd_shows_only_the_bpm() {
    // The tempo LCD no longer carries the meter: it shows only BPM.
    let metrics = TopBarMetrics::for_width(1540.0);
    let bpm = eg_dot_matrix_width("120.0", metrics.tempo_pitch) + 10.0;
    assert!(
        metrics.tempo_lcd >= bpm && metrics.tempo_lcd < bpm + 16.0,
        "{metrics:?}"
    );
    let compact = TopBarMetrics::for_width(1280.0);
    assert!(compact.tempo_lcd >= eg_dot_matrix_width("120.0", compact.tempo_pitch) + 10.0);
}

#[test]
fn arrangement_shows_the_selected_tracks_input_failure_with_devices_closed() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = Studio::with_sample_rate(44_100);
    studio.project.tracks.clear();
    studio.add_audio_track();
    studio.add_audio_track();
    studio.capture_devices = Some((Instant::now(), Err("pulseaudio unavailable".to_owned())));
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 480.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
        },
    );
    let labels = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(&text.galley),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(!studio.show_devices);
    assert!(
        labels
            .iter()
            .any(|label| label.text() == "input unavailable")
    );
    assert!(
        labels
            .iter()
            .any(|label| label.text() == "select track to meter")
    );
    // Maturity 6: each audio header shows its input drop-down (Auto here)
    // instead of an IN button that opened the Devices window.
    assert_eq!(
        labels
            .iter()
            .filter(|label| label.text() == "AUTO" && label.rows.len() == 1)
            .count(),
        2
    );
}

#[test]
fn arrangement_shift_click_and_drag_outside_moves_selection_without_seeking() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(44_100);
    // A real clock keeps separate clicks from reading as one double
    // click (egui counts clicks under 300 ms apart as a double click).
    let frame_time = std::cell::Cell::new(0.0_f64);
    let render = |studio: &mut Studio, events, modifiers| {
        frame_time.set(frame_time.get() + 0.5);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 480.0))),
                time: Some(frame_time.get()),
                modifiers,
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    studio.studio_arrangement(ui);
                });
            },
        );
    };
    render(&mut studio, vec![], egui::Modifiers::NONE);
    let position = |id| {
        ctx.read_response(egui::Id::new(("slate-clip", id)))
            .unwrap()
            .rect
            .center()
    };
    let click = |pos, pressed, modifiers| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers,
    };
    let other = position(4_u64);
    let shift = egui::Modifiers::SHIFT;
    render(&mut studio, vec![egui::Event::PointerMoved(other)], shift);
    render(&mut studio, vec![click(other, true, shift)], shift);
    render(&mut studio, vec![click(other, false, shift)], shift);
    assert_eq!(studio.editor_selection().clips, vec![2, 4]);
    assert_eq!(studio.playhead_frame, 0);

    let first = position(2_u64);
    let plain = egui::Modifiers::NONE;
    render(&mut studio, vec![egui::Event::PointerMoved(first)], plain);
    render(&mut studio, vec![click(first, true, plain)], plain);
    let outside = Pos2::new(first.x + 2.0 * studio.zoom, 550.0);
    render(&mut studio, vec![egui::Event::PointerMoved(outside)], plain);
    render(&mut studio, vec![click(outside, false, plain)], plain);
    assert_eq!(studio.project.tracks[0].clips[0].start.ticks(), 2 * PPQ);
    assert_eq!(studio.project.tracks[1].clips[0].start.ticks(), 2 * PPQ);
    assert_eq!(studio.project.tracks[2].clips[0].start.ticks(), 0);
    assert_eq!(studio.playhead_frame, 0);

    let empty = Pos2::new(first.x + 8.0 * studio.zoom, first.y);
    render(&mut studio, vec![egui::Event::PointerMoved(empty)], plain);
    render(&mut studio, vec![click(empty, true, plain)], plain);
    render(&mut studio, vec![click(empty, false, plain)], plain);
    // Empty MIDI lanes wait through egui's double-click window before
    // committing their single-click seek.
    render(&mut studio, vec![], plain);
    assert!(studio.selected_clip.is_none());
    assert!(studio.playhead_frame > 0);
}

fn arrangement_frame(
    ctx: &egui::Context,
    studio: &mut Studio,
    events: Vec<egui::Event>,
    modifiers: egui::Modifiers,
) {
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 480.0))),
            events,
            modifiers,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
        },
    );
}

fn pointer_button(pos: Pos2, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers,
    }
}

/// Brief 210: dragging across a take lane comps exactly that range as
/// one undo step; clicking a take's header comps the whole take.
#[test]
fn dragging_across_a_take_lane_comps_that_range_in_one_undo_step() {
    let dir = std::env::temp_dir().join(format!("rusty-take-drag-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Comp drag", Tempo::from_bpm(120.0).unwrap());
    studio.view = View::Arrangement;
    studio.zoom = 80.0;
    studio.snap = false;
    let mut track = Track::new(1, "Vox", TrackKind::Audio);
    for take in 1..=3_u64 {
        let path = dir.join(format!("take{take}.wav"));
        write_export_wav(
            &path,
            48_000,
            None,
            DitherMode::Truncation,
            std::iter::once(Ok(vec![0.1 * take as f32; 2 * 96_000])),
        )
        .unwrap();
        track.take_lanes.push(daw_core::TakeLane {
            id: 10 + take,
            take: Clip {
                id: 20 + take,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(4 * PPQ),
                kind: ClipKind::Audio(AudioClip::new(path)),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            },
            partial: false,
        });
    }
    studio.project.tracks = vec![track];
    studio.next_id = 100;
    let ctx = eg_test_context();
    let plain = egui::Modifiers::NONE;
    for _ in 0..2 {
        arrangement_frame(&ctx, &mut studio, vec![], plain);
    }
    // Commit the test's own setup edits before counting.
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    let undo_before = studio.history.undo_len();

    let lane = ctx
        .read_response(egui::Id::new(("take_lane", 1_u64, 11_u64)))
        .unwrap()
        .rect;
    let start = Pos2::new(lane.left() + studio.zoom, lane.center().y);
    let end = Pos2::new(lane.left() + 2.0 * studio.zoom, lane.center().y);
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![
            egui::Event::PointerMoved(start),
            pointer_button(start, true, plain),
        ],
        plain,
    );
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![egui::Event::PointerMoved(end)],
        plain,
    );
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![pointer_button(end, false, plain)],
        plain,
    );
    assert!(studio.error.is_none(), "{:?}", studio.error);
    let comp: Vec<_> = studio.project.tracks[0]
        .clips
        .iter()
        .map(|clip| (clip.start.ticks(), clip.duration.ticks(), clip.take_id))
        .collect();
    assert_eq!(comp, [(PPQ, PPQ, Some(11))]);
    assert_eq!(studio.history.undo_len(), undo_before + 1);

    let head = ctx
        .read_response(egui::Id::new(("take_lane_head", 1_u64, 13_u64)))
        .unwrap()
        .rect;
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![
            egui::Event::PointerMoved(head.center()),
            pointer_button(head.center(), true, plain),
        ],
        plain,
    );
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![pointer_button(head.center(), false, plain)],
        plain,
    );
    let comp: Vec<_> = studio.project.tracks[0]
        .clips
        .iter()
        .map(|clip| clip.take_id)
        .collect();
    assert_eq!(comp, [Some(13)], "the whole take replaces the comp");
    assert_eq!(studio.history.undo_len(), undo_before + 2);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn transport_ranges_and_arrow_seeks_follow_the_active_meter() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.meter_changes = vec![(1, TimeSignature::new(7, 8).unwrap())];
    studio.project.arrangement_loop = None;
    studio.playhead_frame = studio.tick_to_frame(7200);
    studio.toggle_arrangement_loop();
    let range = studio.project.arrangement_loop.unwrap();
    assert_eq!((range.start.ticks(), range.end.ticks()), (7200, 20640));
    assert_eq!(studio.loop_label(), "03 → 07");
    let punch = studio.playhead_bar_range(1);
    assert_eq!((punch.start.ticks(), punch.end.ticks()), (7200, 10560));
    assert_eq!(studio.playhead_step_tick(1, false), 10560);
    assert_eq!(studio.playhead_step_tick(-1, false), 3840);
    assert_eq!(studio.playhead_step_tick(1, true), 7680);
}

#[test]
fn short_loop_and_punch_drags_span_one_actual_bar_with_bar_snap() {
    let plain = egui::Modifiers::NONE;
    for (zone, punch) in [
        ("arrangement_loop_zone", false),
        ("arrangement_punch_zone", true),
    ] {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.zoom = 80.0;
        studio.grid = ArrangeGrid::Bar;
        studio.snap = true;
        studio.project.meter_changes = vec![(1, TimeSignature::new(7, 8).unwrap())];
        studio.project.arrangement_loop = None;
        studio.project.punch_range = None;
        for _ in 0..2 {
            arrangement_frame(&ctx, &mut studio, vec![], plain);
        }
        let zone = ctx.read_response(egui::Id::new(zone)).unwrap().rect;
        let start = Pos2::new(zone.left() + 4.0 * studio.zoom, zone.center().y);
        let end = start + Vec2::new(12.0, 0.0);
        arrangement_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(start),
                pointer_button(start, true, plain),
            ],
            plain,
        );
        arrangement_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(end)],
            plain,
        );
        arrangement_frame(
            &ctx,
            &mut studio,
            vec![pointer_button(end, false, plain)],
            plain,
        );
        let range = if punch {
            studio.project.punch_range
        } else {
            studio.project.arrangement_loop
        }
        .unwrap();
        assert_eq!(range.start.ticks(), 4 * PPQ);
        assert_eq!(range.end.ticks(), 4 * PPQ + 7 * PPQ / 2);
    }
}

#[test]
fn tempo_lane_and_transport_share_the_opening_meter() {
    let mut studio = Studio::with_sample_rate(48_000);
    let seven_eight = TimeSignature::new(7, 8).unwrap();
    let later_meter = TimeSignature::new(5, 4).unwrap();
    studio.apply_tempo_lane_edit(TempoLaneEdit::Meter(3, later_meter));
    studio.apply_tempo_lane_edit(TempoLaneEdit::Meter(0, seven_eight));
    assert_eq!(studio.project.time_signature, seven_eight);
    assert_eq!(studio.project.meter_changes, vec![(3, later_meter)]);
    assert_eq!(studio.bar_ticks(), 7 * PPQ / 2);

    studio
        .project
        .meter_changes
        .insert(0, (0, TimeSignature::default()));
    assert_eq!(studio.opening_time_signature(), TimeSignature::default());
    assert!(studio.set_time_signature(7, 8));
    assert_eq!(studio.project.meter_changes, vec![(3, later_meter)]);
    assert_eq!(studio.opening_time_signature(), seven_eight);
}

#[test]
fn tempo_lane_context_menu_can_author_seven_eight_at_bar_two() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.zoom = 80.0;
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("show_arrangement_tempo"), true));
    let plain = egui::Modifiers::NONE;
    for _ in 0..2 {
        arrangement_frame(&ctx, &mut studio, vec![], plain);
    }
    let lane = ctx
        .read_response(egui::Id::new("arrangement_tempo_lane"))
        .unwrap()
        .rect;
    let point = Pos2::new(lane.left() + 4.5 * studio.zoom, lane.bottom() - 10.0);
    for pressed in [true, false] {
        let click = egui::Event::PointerButton {
            pos: point,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: plain,
        };
        arrangement_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(point), click],
            plain,
        );
    }
    let label_pos = |studio: &mut Studio, label: &str| {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 480.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
            },
        );
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text().starts_with(label) => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing menu label {label}"))
    };
    let click_label = |studio: &mut Studio, label| {
        let pos = label_pos(studio, label);
        for pressed in [true, false] {
            arrangement_frame(
                &ctx,
                studio,
                vec![
                    egui::Event::PointerMoved(pos),
                    pointer_button(pos, pressed, plain),
                ],
                plain,
            );
        }
    };
    label_pos(&mut studio, "time signature at bar 2");
    click_label(&mut studio, "beats");
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![egui::Event::Text("7".into())],
        plain,
    );
    let enter = egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: plain,
    };
    arrangement_frame(&ctx, &mut studio, vec![enter], plain);
    click_label(&mut studio, "1/8");
    click_label(&mut studio, "apply");
    assert_eq!(
        studio.project.meter_changes,
        vec![(1, TimeSignature::new(7, 8).unwrap())]
    );
}

#[test]
fn double_click_tempo_point_accepts_typed_bpm() {
    for bpm in [50.0_f64, 137.5, 220.0, 240.0] {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.zoom = 80.0;
        let at = MusicalTime::from_ticks(PPQ);
        studio
            .project
            .tempo_map
            .insert(at, Tempo::from_bpm(120.0).unwrap())
            .unwrap();
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("show_arrangement_tempo"), true));
        let plain = egui::Modifiers::NONE;
        for _ in 0..2 {
            arrangement_frame(&ctx, &mut studio, vec![], plain);
        }
        let point_id = egui::Id::new(("arrangement_tempo_point", at.ticks()));
        let point = ctx.read_response(point_id).unwrap().rect.center();
        for pressed in [true, false, true, false] {
            arrangement_frame(
                &ctx,
                &mut studio,
                vec![
                    egui::Event::PointerMoved(point),
                    pointer_button(point, pressed, plain),
                ],
                plain,
            );
        }
        for _ in 0..2 {
            arrangement_frame(&ctx, &mut studio, vec![], plain);
        }
        let editor = point_id.with("value");
        let field = ctx.read_response(editor).unwrap().rect.center();
        for pressed in [true, false] {
            arrangement_frame(
                &ctx,
                &mut studio,
                vec![
                    egui::Event::PointerMoved(field),
                    pointer_button(field, pressed, plain),
                ],
                plain,
            );
        }
        assert!(egui::Popup::is_id_open(&ctx, editor));
        arrangement_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::Text(bpm.to_string())],
            plain,
        );
        let enter = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: plain,
        };
        arrangement_frame(&ctx, &mut studio, vec![enter], plain);
        assert_eq!(studio.project.tempo_map.tempo_at(at).unwrap().bpm(), bpm);
    }
}

#[test]
fn tempo_lane_pointer_adds_and_moves_a_point_without_losing_its_ramp() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.zoom = 80.0;
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("show_arrangement_tempo"), true));
    let plain = egui::Modifiers::NONE;
    for _ in 0..2 {
        arrangement_frame(&ctx, &mut studio, vec![], plain);
    }
    let lane = ctx
        .read_response(egui::Id::new("arrangement_tempo_lane"))
        .unwrap()
        .rect;
    let at = Pos2::new(lane.left() + 4.0 * studio.zoom, lane.center().y);
    for pressed in [true, false, true, false] {
        arrangement_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(at),
                pointer_button(at, pressed, plain),
            ],
            plain,
        );
    }
    let start = MusicalTime::from_ticks(4 * PPQ);
    assert_eq!(studio.project.tempo_map.changes().count(), 2);
    assert_eq!(
        studio.project.tempo_map.tempo_at(start).unwrap().bpm(),
        160.0
    );
    studio.apply_tempo_lane_edit(TempoLaneEdit::Ramp(start, true));
    arrangement_frame(&ctx, &mut studio, vec![], plain);
    let point = ctx
        .read_response(egui::Id::new(("arrangement_tempo_point", start.ticks())))
        .unwrap()
        .rect
        .center();
    let target = point + Vec2::new(studio.zoom, 0.0);
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![
            egui::Event::PointerMoved(point),
            pointer_button(point, true, plain),
        ],
        plain,
    );
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![egui::Event::PointerMoved(target)],
        plain,
    );
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![pointer_button(target, false, plain)],
        plain,
    );
    let moved = MusicalTime::from_ticks(5 * PPQ);
    assert_eq!(
        studio
            .project
            .tempo_map
            .changes()
            .map(|(at, _)| at)
            .collect::<Vec<_>>(),
        vec![MusicalTime::ZERO, moved]
    );
    assert!(studio.project.tempo_map.is_ramp_start(moved));
    assert_eq!(studio.playhead_frame, 0);
}

#[test]
fn tempo_lane_draws_and_drags_points_outside_20_to_300_bpm_where_they_are() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.zoom = 80.0;
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("show_arrangement_tempo"), true));
    let plain = egui::Modifiers::NONE;
    let beat = |quarter: i64| MusicalTime::from_ticks(quarter * PPQ);
    for (quarter, bpm) in [(0, 400.0), (4, 350.0), (8, 10.0)] {
        let tempo = Tempo::from_bpm(bpm).unwrap();
        studio
            .project
            .tempo_map
            .insert(beat(quarter), tempo)
            .unwrap();
    }
    for _ in 0..2 {
        arrangement_frame(&ctx, &mut studio, vec![], plain);
    }
    let point = |quarter: i64| {
        let id = egui::Id::new(("arrangement_tempo_point", beat(quarter).ticks()));
        ctx.read_response(id).unwrap().rect.center()
    };
    assert!(point(0).y < point(4).y, "400 BPM must sit above 350 BPM");
    for (from, to, bpm) in [(4, 5, 350.0), (8, 9, 10.0)] {
        let start = point(from);
        let target = start + Vec2::new(studio.zoom, 0.0);
        for events in [
            vec![
                egui::Event::PointerMoved(start),
                pointer_button(start, true, plain),
            ],
            vec![egui::Event::PointerMoved(target)],
            vec![pointer_button(target, false, plain)],
        ] {
            arrangement_frame(&ctx, &mut studio, events, plain);
        }
        let map = &studio.project.tempo_map;
        assert!(map.changes().any(|(at, _)| at == beat(to)));
        assert_eq!(map.tempo_at(beat(to)).unwrap().bpm(), bpm);
        arrangement_frame(&ctx, &mut studio, vec![], plain);
    }
}

#[test]
fn clip_body_seeks_on_release_but_edges_modifiers_and_drags_do_not() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(44_100);
    studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(90.0).unwrap());
    studio
        .project
        .tempo_map
        .insert(
            MusicalTime::from_ticks(PPQ * 2),
            Tempo::from_bpm(60.0).unwrap(),
        )
        .unwrap();
    studio.project.time_signature = TimeSignature::new(7, 8).unwrap();
    for zoom in [28.0, 100.0] {
        studio.zoom = zoom;
        for _ in 0..2 {
            arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
        }
        let rect = ctx
            .read_response(egui::Id::new(("slate-clip", 2_u64)))
            .unwrap()
            .rect;
        let pos = rect.center();
        let expected = studio.tick_to_frame(4 * PPQ);
        studio.playhead_frame = 0;
        arrangement_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(pos),
                pointer_button(pos, true, egui::Modifiers::NONE),
            ],
            egui::Modifiers::NONE,
        );
        assert_eq!(studio.playhead_frame, 0, "must wait for release");
        arrangement_frame(
            &ctx,
            &mut studio,
            vec![pointer_button(pos, false, egui::Modifiers::NONE)],
            egui::Modifiers::NONE,
        );
        assert_eq!(studio.playhead_frame, expected);
        assert_eq!(studio.selected_clip, Some(2));
        // An edge click selects but does not seek.
        let edge = Pos2::new(rect.right() - 2.0, pos.y);
        for pressed in [true, false] {
            arrangement_frame(
                &ctx,
                &mut studio,
                vec![
                    egui::Event::PointerMoved(edge),
                    pointer_button(edge, pressed, egui::Modifiers::NONE),
                ],
                egui::Modifiers::NONE,
            );
        }
        assert_eq!(studio.playhead_frame, expected);
        // Even releasing Shift before the mouse must not turn selection into a seek.
        let target = Pos2::new(pos.x - zoom, pos.y);
        arrangement_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(target),
                pointer_button(target, true, egui::Modifiers::SHIFT),
            ],
            egui::Modifiers::SHIFT,
        );
        arrangement_frame(
            &ctx,
            &mut studio,
            vec![pointer_button(target, false, egui::Modifiers::NONE)],
            egui::Modifiers::NONE,
        );
        assert_eq!(studio.playhead_frame, expected);
    }
}

fn drag(ctx: &egui::Context, studio: &mut Studio, from: Pos2, to: Pos2) {
    arrangement_frame(
        ctx,
        studio,
        vec![
            egui::Event::PointerMoved(from),
            pointer_button(from, true, egui::Modifiers::NONE),
        ],
        egui::Modifiers::NONE,
    );
    for step in 1..=4 {
        let at = from + (to - from) * (step as f32 / 4.0);
        arrangement_frame(
            ctx,
            studio,
            vec![egui::Event::PointerMoved(at)],
            egui::Modifiers::NONE,
        );
    }
    arrangement_frame(
        ctx,
        studio,
        vec![pointer_button(to, false, egui::Modifiers::NONE)],
        egui::Modifiers::NONE,
    );
}

#[test]
fn dragging_the_top_of_the_ruler_draws_moves_and_resizes_the_loop_without_seeking() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.zoom = 40.0;
    for _ in 0..2 {
        arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
    }
    let zone = ctx
        .read_response(egui::Id::new("arrangement_loop_zone"))
        .unwrap()
        .rect;
    let y = zone.center().y;
    let zoom = studio.zoom;
    let beat_x = |beat: f32| zone.left() + beat * zoom;
    drag(
        &ctx,
        &mut studio,
        Pos2::new(beat_x(4.1), y),
        Pos2::new(beat_x(11.9), y),
    );
    let range = studio.project.arrangement_loop.expect("loop drawn");
    assert!(range.enabled);
    assert_eq!(
        (range.start.ticks(), range.end.ticks()),
        (4 * PPQ, 12 * PPQ)
    );
    assert_eq!(studio.playhead_frame, 0, "loop gestures never seek");
    // Drag the end edge out by two beats.
    drag(
        &ctx,
        &mut studio,
        Pos2::new(beat_x(12.0), y),
        Pos2::new(beat_x(14.0), y),
    );
    let range = studio.project.arrangement_loop.unwrap();
    assert_eq!(
        (range.start.ticks(), range.end.ticks()),
        (4 * PPQ, 14 * PPQ)
    );
    // Drag the body: length is kept.
    drag(
        &ctx,
        &mut studio,
        Pos2::new(beat_x(8.0), y),
        Pos2::new(beat_x(6.0), y),
    );
    let range = studio.project.arrangement_loop.unwrap();
    assert_eq!(
        (range.start.ticks(), range.end.ticks()),
        (2 * PPQ, 12 * PPQ)
    );
    // Double-click switches it off and on.
    let at = Pos2::new(beat_x(5.0), y);
    for _ in 0..2 {
        for pressed in [true, false] {
            arrangement_frame(
                &ctx,
                &mut studio,
                vec![
                    egui::Event::PointerMoved(at),
                    pointer_button(at, pressed, egui::Modifiers::NONE),
                ],
                egui::Modifiers::NONE,
            );
        }
    }
    assert!(!studio.project.arrangement_loop.unwrap().enabled);
    assert_eq!(studio.playhead_frame, 0);
}

#[test]
fn automation_lane_adds_drags_and_removes_points() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.zoom = 40.0;
    studio.snap = true;
    let id = studio.project.tracks[0].id;
    studio.add_automation_lane(id, AutomationTarget::Volume);
    // The lane starts flat at the fader, at the playhead.
    assert_eq!(studio.project.tracks[0].automation[0].points.len(), 1);
    for _ in 0..2 {
        arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
    }
    let lane = ctx
        .read_response(egui::Id::new(("automation-lane", id, 0_usize)))
        .unwrap()
        .rect;
    let zoom = studio.zoom;
    let beat_x = |beat: f32| lane.left() + beat * zoom;
    let rows_before = arrangement_track_height(&studio.project.tracks[0]);
    assert!(lane.top() >= rows_before, "lane sits under the clip row");
    // Click near the bottom at beat 8: a point close to silence.
    let click = Pos2::new(beat_x(8.05), lane.bottom() - 7.0);
    for pressed in [true, false] {
        arrangement_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(click),
                pointer_button(click, pressed, egui::Modifiers::NONE),
            ],
            egui::Modifiers::NONE,
        );
    }
    let points = studio.project.tracks[0].automation[0].points.clone();
    assert_eq!(points.len(), 2);
    assert_eq!(
        points[1].time.ticks(),
        8 * PPQ,
        "snapped to the sixteenth grid"
    );
    assert!(points[1].value < 0.1);
    // Drag that point to the top at beat 10.
    let top = Pos2::new(beat_x(10.0), lane.top() + 6.0);
    drag(&ctx, &mut studio, click, top);
    let points = studio.project.tracks[0].automation[0].points.clone();
    assert_eq!(points.len(), 2);
    assert_eq!(points[1].time.ticks(), 10 * PPQ);
    assert!(
        (points[1].value - 2.0).abs() < 0.05,
        "top of the lane is +6 dB"
    );
    assert!(studio.automation_drag.is_none());
    // Right-click removes it.
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![
            egui::Event::PointerMoved(top),
            egui::Event::PointerButton {
                pos: top,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        egui::Modifiers::NONE,
    );
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![egui::Event::PointerButton {
            pos: top,
            button: egui::PointerButton::Secondary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
        egui::Modifiers::NONE,
    );
    assert_eq!(studio.project.tracks[0].automation[0].points.len(), 1);
}

#[test]
fn alt_drag_bends_the_outgoing_segment_without_moving_points() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.zoom = 40.0;
    let id = studio.project.tracks[0].id;
    studio.add_automation_lane(id, AutomationTarget::Volume);
    studio.project.tracks[0].automation[0].set_point(MusicalTime::from_ticks(8 * PPQ), 0.25);
    let before = studio.project.tracks[0].automation[0].points.clone();
    for _ in 0..2 {
        arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
    }
    let lane = ctx
        .read_response(egui::Id::new(("automation-lane", id, 0_usize)))
        .unwrap()
        .rect;
    let start = Pos2::new(lane.left() + 4.0 * studio.zoom, lane.bottom() - 10.0);
    let end = start - Vec2::new(0.0, 30.0);
    let alt = egui::Modifiers {
        alt: true,
        ..egui::Modifiers::NONE
    };
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![
            egui::Event::PointerMoved(start),
            pointer_button(start, true, alt),
        ],
        alt,
    );
    arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(end)], alt);
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![pointer_button(end, false, alt)],
        alt,
    );
    let points = &studio.project.tracks[0].automation[0].points;
    assert!(
        matches!(points[0].segment, AutomationSegment::Curve { bend } if f32::from(bend) > 0.0)
    );
    assert_eq!(points[0].time, before[0].time);
    assert_eq!(points[0].value, before[0].value);
    assert_eq!(points[1], before[1]);
    assert!(studio.automation_drag.is_none());
}

fn legend_center(output: &egui::FullOutput, legend: &str) -> Option<Pos2> {
    output.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(text) if text.galley.text() == legend => {
            Some(text.pos + text.galley.size() * 0.5)
        }
        _ => None,
    })
}

#[test]
fn native_effect_cards_author_resonance_and_wet_lanes() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    let track = studio.project.tracks[0].id;
    studio.selected_track = Some(track);
    for (kind, param, label, value) in [
        (
            BuiltinEffectKind::Filter,
            daw_core::EffectParam::Resonance,
            "show resonance automation",
            0.37,
        ),
        (
            BuiltinEffectKind::Bitcrusher,
            daw_core::EffectParam::Wet,
            "show wet automation",
            0.63,
        ),
        (
            BuiltinEffectKind::Flanger,
            daw_core::EffectParam::Wet,
            "show mix automation",
            0.41,
        ),
        (
            BuiltinEffectKind::Phaser,
            daw_core::EffectParam::Wet,
            "show mix automation",
            0.29,
        ),
        (
            BuiltinEffectKind::AutoPan,
            daw_core::EffectParam::LfoDepth,
            "show depth automation",
            0.77,
        ),
    ] {
        let mut effect = BuiltinEffect::new(kind);
        effect.beat.resonance = value;
        effect.wet = value;
        effect.beat.auto_pan.depth = value;
        let uid = effect.uid;
        studio.effect_chain_mut(track).unwrap().clear();
        studio.effect_chain_mut(track).unwrap().push(effect);
        let mut frame = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 480.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| studio.draw_effect_chain(ui, DEVICE_HEIGHT));
                },
            )
        };
        for name in ["automation", label] {
            let output = frame(Vec::new());
            let button = legend_center(&output, name).expect("device card exposes the action");
            for pressed in [true, false] {
                let _ = frame(vec![
                    egui::Event::PointerMoved(button),
                    pointer_button(button, pressed, egui::Modifiers::NONE),
                ]);
            }
        }
        let lane = studio.project.tracks[0]
            .automation
            .iter()
            .find(|lane| {
                lane.target
                    == AutomationTarget::DeviceParam {
                        device_uid: uid,
                        param: param as u16,
                    }
            })
            .expect("lane created");
        assert!((lane.points[0].value - value).abs() < 1e-6);
    }
}

#[test]
fn filter_card_authors_and_reveals_track_and_master_cutoff_lanes() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    let track_id = studio.project.tracks[0].id;
    // The master lane begins below the viewport and must scroll into view.
    for id in 100..118 {
        studio
            .project
            .tracks
            .push(Track::new(id, "Empty", TrackKind::Midi));
    }
    studio.selected_track = Some(track_id);
    for owner in [track_id, MASTER_CHANNEL_KEY] {
        if owner == MASTER_CHANNEL_KEY {
            studio.select_master();
        }
        let mut effect = BuiltinEffect::new(BuiltinEffectKind::Filter);
        effect.beat.cutoff_hz = 200.0;
        let uid = effect.uid;
        studio.effect_chain_mut(owner).unwrap().push(effect);

        let mut card_frame = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 480.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| studio.draw_effect_chain(ui, DEVICE_HEIGHT));
                },
            )
        };
        for name in ["automation", "show cutoff automation"].repeat(2) {
            let output = card_frame(Vec::new());
            let button = legend_center(&output, name).expect("FILTER card exposes the action");
            for pressed in [true, false] {
                let _ = card_frame(vec![
                    egui::Event::PointerMoved(button),
                    pointer_button(button, pressed, egui::Modifiers::NONE),
                ]);
            }
        }
        let lanes = studio.automation_lanes_mut(owner).unwrap();
        assert_eq!(lanes.len(), 1, "reopening the lane must not duplicate it");
        let target = lanes[0].target;
        let param = daw_core::EffectParam::Cutoff as u16;
        assert_eq!(
            target,
            if owner == MASTER_CHANNEL_KEY {
                AutomationTarget::MasterDevice {
                    device_uid: uid,
                    param,
                }
            } else {
                AutomationTarget::DeviceParam {
                    device_uid: uid,
                    param,
                }
            }
        );
        assert!((lanes[0].points[0].value - 1.0 / 3.0).abs() < 1e-6);
        for _ in 0..35 {
            arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
        }
        let lane = ctx
            .read_response(egui::Id::new(("automation-lane", owner, 0_usize)))
            .expect("lane scrolled into the Arrangement viewport")
            .interact_rect;
        let point = Pos2::new(lane.left() + studio.zoom * 2.0, lane.center().y);
        assert!(lane.contains(point));
        for pressed in [true, false] {
            arrangement_frame(
                &ctx,
                &mut studio,
                vec![
                    egui::Event::PointerMoved(point),
                    pointer_button(point, pressed, egui::Modifiers::NONE),
                ],
                egui::Modifiers::NONE,
            );
        }
        assert_eq!(
            studio.automation_lanes_mut(owner).unwrap()[0].points.len(),
            2
        );
        assert_eq!(studio.effect_chain(owner).unwrap()[0].beat.cutoff_hz, 200.0);

        let on = ctx
            .read_response(egui::Id::new(("automation-key", owner, 0_usize, "on")))
            .unwrap()
            .interact_rect
            .center();
        for pressed in [true, false] {
            arrangement_frame(
                &ctx,
                &mut studio,
                vec![
                    egui::Event::PointerMoved(on),
                    pointer_button(on, pressed, egui::Modifiers::NONE),
                ],
                egui::Modifiers::NONE,
            );
        }
        assert!(!studio.automation_lanes_mut(owner).unwrap()[0].enabled);
    }
    let bytes = daw_core::project_to_json(&studio.project, false).unwrap();
    assert_eq!(
        daw_core::load_project_bytes(&bytes).unwrap().project,
        studio.project
    );
}

#[test]
fn ruler_stays_pinned_and_seeks_with_both_scroll_offsets() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    for id in 10..30 {
        studio
            .project
            .tracks
            .push(Track::new(id, "Empty", TrackKind::Audio));
    }
    arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
    let before = ctx
        .read_response(egui::Id::new("arrangement_seek_ruler"))
        .unwrap()
        .rect;
    let mouse = Pos2::new(850.0, 300.0);
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![
            egui::Event::PointerMoved(mouse),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(-300.0, -240.0),
                modifiers: egui::Modifiers::NONE,
            },
        ],
        egui::Modifiers::NONE,
    );
    for _ in 0..30 {
        arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
    }
    let after = ctx
        .read_response(egui::Id::new("arrangement_seek_ruler"))
        .unwrap()
        .rect;
    assert!((before.top() - after.top()).abs() < 0.1);
    assert!(after.left() < before.left() - 100.0);
    let pos = Pos2::new(700.0, after.center().y);
    for pressed in [true, false] {
        arrangement_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(pos),
                pointer_button(pos, pressed, egui::Modifiers::NONE),
            ],
            egui::Modifiers::NONE,
        );
    }
    let expected = timeline_seek_frame(
        pos.x,
        after.left() - TRACK_HEADER_W,
        studio.zoom,
        &studio.project.tempo_map,
        studio.sample_rate,
    );
    assert_eq!(studio.playhead_frame, expected);
    // A ruler drag never becomes a click-to-seek.
    let dest = pos + Vec2::new(80.0, 0.0);
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![pointer_button(pos, true, egui::Modifiers::NONE)],
        egui::Modifiers::NONE,
    );
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![egui::Event::PointerMoved(dest)],
        egui::Modifiers::NONE,
    );
    arrangement_frame(
        &ctx,
        &mut studio,
        vec![pointer_button(dest, false, egui::Modifiers::NONE)],
        egui::Modifiers::NONE,
    );
    assert_eq!(studio.playhead_frame, expected);
}

#[test]
fn empty_lane_click_seeks_to_the_exact_frame_after_zoom_and_scroll() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(127.0).unwrap());
    studio
        .project
        .tracks
        .insert(0, Track::new(77, "Empty", TrackKind::Audio));
    for zoom in [24.0, 56.0, 140.0] {
        studio.zoom = zoom;
        for _ in 0..2 {
            arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
        }
        let mouse = Pos2::new(800.0, 300.0);
        arrangement_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(mouse),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(-120.0, 0.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            egui::Modifiers::NONE,
        );
        for _ in 0..20 {
            arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
        }
        let ruler = ctx
            .read_response(egui::Id::new("arrangement_seek_ruler"))
            .unwrap()
            .rect;
        let lane = ctx
            .read_response(egui::Id::new(("arrangement_track_lane", 77_u64)))
            .unwrap()
            .rect;
        // An empty track, somewhere in the visible part of the scrolled lane.
        let pos = Pos2::new(900.0, lane.center().y);
        studio.selected_clip = None;
        studio.playhead_frame = 0;
        for pressed in [true, false] {
            arrangement_frame(
                &ctx,
                &mut studio,
                vec![
                    egui::Event::PointerMoved(pos),
                    pointer_button(pos, pressed, egui::Modifiers::NONE),
                ],
                egui::Modifiers::NONE,
            );
        }
        let expected = timeline_seek_frame(
            pos.x,
            ruler.left() - TRACK_HEADER_W,
            studio.zoom,
            &studio.project.tempo_map,
            studio.sample_rate,
        );
        assert!(expected > 0);
        assert_eq!(studio.playhead_frame, expected, "zoom {zoom}");
        assert!(
            studio.selected_clip.is_none(),
            "an empty lane click must not select a clip"
        );
    }
}

#[test]
fn timeline_x_maps_to_exact_playback_seconds() {
    let origin = 20.0;
    let start = origin + TRACK_HEADER_W;
    assert_eq!(
        timeline_seek_frame(start, origin, 56.0, &daw_core::TempoMap::default(), 44_100),
        0
    );
    assert_eq!(
        timeline_seek_frame(
            start + 8.0 * 56.0,
            origin,
            56.0,
            &daw_core::TempoMap::default(),
            44_100
        ),
        176_400
    );
    assert_eq!(
        timeline_seek_frame(
            start - 50.0,
            origin,
            56.0,
            &daw_core::TempoMap::default(),
            44_100
        ),
        0
    );
}

#[test]
fn clicking_empty_timeline_lane_can_seek_to_four_seconds() {
    let ctx = eg_test_context();
    let click = Pos2::new(20.0 + TRACK_HEADER_W + 8.0 * 56.0, 185.0);
    let render = |events: Vec<egui::Event>| {
        let mut seek = None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 480.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let response = ui.interact(
                        Rect::from_min_size(
                            Pos2::new(20.0 + TRACK_HEADER_W, 135.0),
                            Vec2::new(800.0, 100.0),
                        ),
                        egui::Id::new("empty_timeline_lane"),
                        Sense::click(),
                    );
                    if response.clicked()
                        && let Some(pos) = response.interact_pointer_pos()
                    {
                        seek = Some(timeline_seek_frame(
                            pos.x,
                            20.0,
                            56.0,
                            &daw_core::TempoMap::default(),
                            44_100,
                        ));
                    }
                });
            },
        );
        seek
    };
    assert_eq!(render(vec![]), None);
    assert_eq!(render(vec![egui::Event::PointerMoved(click)]), None);
    assert_eq!(
        render(vec![egui::Event::PointerButton {
            pos: click,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        }]),
        None
    );
    assert_eq!(
        render(vec![egui::Event::PointerButton {
            pos: click,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        }]),
        Some(176_400)
    );
}

#[test]
fn right_click_on_a_track_lane_opens_that_tracks_menu() {
    let ctx = eg_test_context();
    let right_click_at = Pos2::new(550.0, 185.0);
    let render = |events: Vec<egui::Event>| {
        let mut menu_open = false;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 480.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let response = ui.interact(
                        Rect::from_min_size(Pos2::new(180.0, 135.0), Vec2::new(690.0, 100.0)),
                        egui::Id::new("test_track_content_lane"),
                        Sense::click(),
                    );
                    let mut command = None;
                    response.context_menu(|ui| {
                        eg_menu_body(ui);
                        track_context_menu(ui, 7, TrackKind::Midi, None, &[], false, &mut command);
                    });
                    menu_open = response.context_menu_opened();
                });
            },
        );
        menu_open
    };
    assert!(!render(vec![]));
    assert!(!render(vec![egui::Event::PointerMoved(right_click_at)]));
    let _ = render(vec![egui::Event::PointerButton {
        pos: right_click_at,
        button: egui::PointerButton::Secondary,
        pressed: true,
        modifiers: Default::default(),
    }]);
    assert!(
        render(vec![egui::Event::PointerButton {
            pos: right_click_at,
            button: egui::PointerButton::Secondary,
            pressed: false,
            modifiers: Default::default(),
        }]),
        "Right-click inside the arrangement lane failed to open its track menu"
    );
}

fn head_rect(ctx: &egui::Context, id: u64) -> Rect {
    ctx.read_response(egui::Id::new(("arrangement_track_head", id)))
        .unwrap()
        .rect
}

#[test]
fn arrangement_group_fold_hides_nested_rows_and_preserves_inner_fold() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    let outer = Track::new(1, "Beat", TrackKind::Group);
    let mut inner = Track::new(2, "Drums", TrackKind::Group);
    inner.group_id = Some(1);
    let mut kick = Track::new(3, "Kick", TrackKind::Midi);
    kick.group_id = Some(2);
    let bass = Track::new(4, "Bass", TrackKind::Midi);
    studio.project.tracks = vec![outer, inner, kick, bass];
    for _ in 0..2 {
        arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
    }
    let bass_open_y = head_rect(&ctx, 4).top() - head_rect(&ctx, 1).top();
    let inner_button = head_rect(&ctx, 2).min + Vec2::new(51.0, 18.0);
    let outer_button = head_rect(&ctx, 1).min + Vec2::new(45.0, 18.0);
    let click = |studio: &mut Studio, pos| {
        arrangement_frame(
            &ctx,
            studio,
            vec![egui::Event::PointerMoved(pos)],
            egui::Modifiers::NONE,
        );
        for pressed in [true, false] {
            arrangement_frame(
                &ctx,
                studio,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
                egui::Modifiers::NONE,
            );
        }
        for _ in 0..3 {
            arrangement_frame(&ctx, studio, vec![], egui::Modifiers::NONE);
        }
    };
    let before = studio.project.clone();
    click(&mut studio, inner_button);
    assert_eq!(studio.folded_arrangement_groups, HashSet::from([2]));
    let bass_inner_folded_y = head_rect(&ctx, 4).top() - head_rect(&ctx, 1).top();
    assert!(
        bass_inner_folded_y < bass_open_y,
        "Bass row offset: {bass_open_y} → {bass_inner_folded_y}"
    );

    click(&mut studio, outer_button);
    assert_eq!(studio.folded_arrangement_groups, HashSet::from([1, 2]));
    assert!(head_rect(&ctx, 4).top() - head_rect(&ctx, 1).top() < bass_inner_folded_y);
    click(&mut studio, outer_button);
    assert_eq!(
        head_rect(&ctx, 4).top() - head_rect(&ctx, 1).top(),
        bass_inner_folded_y
    );
    assert_eq!(studio.folded_arrangement_groups, HashSet::from([2]));
    assert_eq!(studio.project, before);
}

#[test]
fn dragging_a_track_header_reorders_tracks() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    let order = studio
        .project
        .tracks
        .iter()
        .map(|t| t.id)
        .collect::<Vec<_>>();
    assert!(order.len() >= 3);
    for _ in 0..2 {
        arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
    }
    // Grab the empty lower-left of the first header (below its buttons).
    let first = head_rect(&ctx, order[0]);
    let third = head_rect(&ctx, order[2]);
    let from = Pos2::new(first.left() + 6.0, first.bottom() - 4.0);
    let to = Pos2::new(from.x, third.bottom() - 2.0);
    drag(&ctx, &mut studio, from, to);
    let now = studio
        .project
        .tracks
        .iter()
        .map(|t| t.id)
        .collect::<Vec<_>>();
    assert_eq!(
        now[..3],
        [order[1], order[2], order[0]],
        "first track moved below the third"
    );
    assert!(studio.arrange_drag.gesture().is_none());
}

#[test]
fn rubber_band_in_the_lanes_selects_every_track_it_touches() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.zoom = 28.0;
    let order = studio
        .project
        .tracks
        .iter()
        .map(|t| t.id)
        .collect::<Vec<_>>();
    for _ in 0..2 {
        arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
    }
    let first = head_rect(&ctx, order[0]);
    let third = head_rect(&ctx, order[2]);
    // Far right of the lanes, past the demo clips.
    let from = Pos2::new(1080.0, first.top() + 8.0);
    let to = Pos2::new(1040.0, third.top() + 8.0);
    drag(&ctx, &mut studio, from, to);
    for id in &order[..3] {
        assert!(
            studio.selected_tracks.contains(id),
            "track {id} not selected: {:?}",
            studio.selected_tracks
        );
    }
    assert_eq!(
        studio
            .project
            .tracks
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        order,
        "a band never moves tracks"
    );
}
