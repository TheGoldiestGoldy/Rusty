// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

/// A context that has drawn its first frames and asks for nothing.
fn quiet_context() -> egui::Context {
    let ctx = eg_test_context();
    for _ in 0..3 {
        let _ = ctx.run(egui::RawInput::default(), |_| {});
    }
    ctx
}

/// Run one frame. Returns when egui wants the next.
fn next_frame(
    ctx: &egui::Context,
    input: egui::RawInput,
    run: impl FnMut(&egui::Context),
) -> Duration {
    ctx.run(input, run).viewport_output[&egui::ViewportId::ROOT].repaint_delay
}

fn at(time: f64) -> egui::RawInput {
    egui::RawInput {
        time: Some(time),
        ..Default::default()
    }
}

fn unfocused() -> egui::RawInput {
    egui::RawInput {
        focused: false,
        ..Default::default()
    }
}

fn minimized() -> egui::RawInput {
    let mut input = egui::RawInput::default();
    input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .minimized = Some(true);
    input
}

#[test]
fn a_delayed_frame_comes_when_it_was_asked_for() {
    let ctx = quiet_context();
    for millis in [16, 33, 50, 250] {
        let delay = Duration::from_millis(millis);
        let due = next_frame(&ctx, Default::default(), |ctx| after(ctx, delay));
        assert_eq!(due, delay);
    }
}

#[test]
fn motion_runs_at_thirty_frames_and_at_ten_when_nobody_looks() {
    let ctx = quiet_context();
    let moving = |input, plugin_window| {
        next_frame(&ctx, input, |ctx| {
            begin_frame(ctx, true, false, plugin_window)
        })
    };
    assert_eq!(moving(Default::default(), false), MOTION);
    assert_eq!(moving(unfocused(), false), AWAY);
    assert_eq!(
        moving(unfocused(), true),
        MOTION,
        "a plug-in window is open"
    );
    assert_eq!(moving(minimized(), true), AWAY);
}

#[test]
fn a_stopped_silent_window_asks_for_no_frame() {
    let ctx = quiet_context();
    let studio = Studio::with_sample_rate(48_000);
    let due = next_frame(&ctx, Default::default(), |ctx| {
        studio.begin_paced_frame(ctx);
    });
    assert_eq!(due, Duration::MAX);
}

#[test]
fn an_unplugged_controller_keeps_its_reconnect_poll() {
    let ctx = quiet_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.midi_ports.insert(
        "unplugged controller".into(),
        MidiPortSetting {
            remote: true,
            ..Default::default()
        },
    );
    let due = next_frame(&ctx, unfocused(), |ctx| {
        studio.begin_paced_frame(ctx);
        studio.schedule_midi_polls(ctx);
    });
    assert_eq!(due, Duration::from_secs(1));
}

#[test]
fn input_keeps_the_window_drawing_until_its_sound_can_show() {
    let ctx = quiet_context();
    let mut press = at(10.0);
    press
        .events
        .push(egui::Event::PointerMoved(Pos2::new(5.0, 5.0)));
    let due = |input| next_frame(&ctx, input, |ctx| begin_frame(ctx, false, true, false));
    due(press);
    due(at(10.02));
    assert_eq!(due(at(10.1)), MOTION);
    assert_eq!(due(at(10.3)), Duration::MAX);
}

#[test]
fn a_take_keeps_its_pace_in_a_window_nobody_looks_at() {
    let ctx = quiet_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.playing = true;
    let due = |studio: &Studio| {
        next_frame(&ctx, unfocused(), |ctx| {
            studio.begin_paced_frame(ctx);
            studio.schedule_playback_frame(ctx);
        })
    };
    assert_eq!(due(&studio), AWAY);
    let map = studio.project.tempo_map.clone();
    studio.midi_take = Some(MidiTake::new(1, 0, 48_000, map));
    assert_eq!(due(&studio), MOTION);
}

#[test]
fn an_unconfirmed_panic_is_polled_even_when_nobody_looks() {
    let ctx = quiet_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.midi_pending_panics.insert(1);
    let due = next_frame(&ctx, unfocused(), |ctx| {
        studio.begin_paced_frame(ctx);
        studio.schedule_midi_polls(ctx);
    });
    assert_eq!(due, MOTION);
}

#[test]
fn the_playing_top_bar_draws_at_thirty_frames() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.playing = true;
    let mut due = Duration::ZERO;
    for _ in 0..4 {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 900.0))),
            ..Default::default()
        };
        due = next_frame(&ctx, input, |ctx| {
            studio.begin_hover_help(ctx);
            studio.studio_transport(ctx);
            studio.finish_hover_help(ctx);
        });
    }
    assert_eq!(due, MOTION);
}

#[test]
fn a_needle_falls_in_real_time_at_thirty_frames() {
    let ctx = quiet_context();
    let id = egui::Id::new("needle");
    let _ = ctx.run(at(10.0), |_| {});
    ctx.data_mut(|data| data.insert_temp(id, 20.0_f32));
    let mut needle = 20.0;
    for frame in 1..=9 {
        let due = next_frame(&ctx, at(10.0 + f64::from(frame) / 30.0), |ctx| {
            needle = eg_spring_needle(ctx, id, 0.0);
        });
        assert_eq!(due, MOTION);
    }
    // It falls to 37% in 300 ms.
    assert!((needle - 20.0 * (-1.0_f32).exp()).abs() < 0.1, "{needle}");
}

/// A closed gate reports the same reduction for as long as nothing sounds.
#[test]
fn a_needle_that_has_arrived_asks_for_no_frame() {
    let ctx = quiet_context();
    let id = egui::Id::new("needle");
    let mut last = (0.0, Duration::ZERO);
    for frame in 0..60 {
        last.1 = next_frame(&ctx, at(10.0 + f64::from(frame) / 30.0), |ctx| {
            last.0 = eg_spring_needle(ctx, id, 24.0);
        });
    }
    assert_eq!(last, (24.0, Duration::MAX));
}

/// The tuner hears a hum far below the meters. Its strobe rests with them.
#[test]
fn the_tuner_strobe_moves_only_with_the_meters() {
    let ctx = quiet_context();
    let draw = |time: f64, live: bool| {
        ctx.run(at(time), |ctx| {
            begin_frame(ctx, live, false, false);
            egui::CentralPanel::default().show(ctx, |ui| {
                let hum = Pitch {
                    hz: 98.6,
                    note: 43,
                    cents: 10.6,
                };
                draw_tuner(ui, Some(hum));
            });
        })
        .shapes
    };
    for frame in 0..3 {
        draw(9.0 + f64::from(frame) / 10.0, false);
    }
    let still = draw(10.0, false);
    assert!(draw(10.7, false) == still, "nothing on the meters");
    let first = draw(11.0, true);
    assert!(first != still && draw(11.7, true) != first, "a note sounds");
}

/// The whole window with one instrument and a FLANGER in the Channel.
fn studio_with(kind: BuiltinKind) -> (egui::Context, Studio) {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = Studio::with_sample_rate(48_000);
    studio.backend = Backend::Alsa;
    studio.settings.alsa_output = None;
    studio.project.tracks = vec![Track::new(7, "keys", TrackKind::Midi)];
    studio.selected_track = Some(7);
    studio.assign_native_device(kind, 0);
    studio.project.tracks[0]
        .effects
        .push(BuiltinEffect::new(BuiltinEffectKind::Flanger));
    studio.detail = Detail::Channel;
    studio.detail_height = 900.0;
    (ctx, studio)
}

fn window_frame(
    ctx: &egui::Context,
    studio: &mut Studio,
    time: f64,
    events: Vec<egui::Event>,
) -> (Vec<egui::epaint::ClippedShape>, Duration) {
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(2600.0, 1600.0))),
        events,
        ..at(time)
    };
    let output = ctx.run(input, |ctx| studio.update_with_drop_release(ctx, None));
    let due = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    (output.shapes, due)
}

fn shows(shapes: &[egui::epaint::ClippedShape], word: &str) -> bool {
    let text = |shape: &egui::Shape| matches!(shape, egui::Shape::Text(text) if text.galley.text().contains(word));
    shapes.iter().any(|shape| text(&shape.shape))
}

/// The owner chose this on 28 December 2026: nothing moves by itself while
/// Rusty is idle, not even during the first minute after the last click.
#[test]
fn a_stopped_window_shows_one_still_picture() {
    for (kind, face) in [
        (BuiltinKind::June, "voices"),
        (BuiltinKind::Tines, "rusty tines 73"),
    ] {
        let (ctx, mut studio) = studio_with(kind);
        let mut time = 10.0;
        for step in 0..5 {
            let place = Pos2::new(900.0 + step as f32, 1200.0);
            let moved = vec![egui::Event::PointerMoved(place)];
            window_frame(&ctx, &mut studio, time, moved);
            time += 0.15;
        }
        // Tooltips and fades that answer the pointer may finish.
        for _ in 0..15 {
            window_frame(&ctx, &mut studio, time, Vec::new());
            time += 0.15;
        }
        let (still, _) = window_frame(&ctx, &mut studio, time, Vec::new());
        // Everything that used to move by itself is really in the picture.
        for word in [face, "FLANGER", "no soundfont banks"] {
            assert!(shows(&still, word), "{kind:?} without {word}");
        }
        let scope = studio.top_bar_scope_rect;
        let readout = studio.hover_help.slot;
        let gap = Rect::from_min_max(
            Pos2::new(studio.top_bar_left_end, scope.top()),
            Pos2::new(
                readout.map_or(scope, |(_, rect)| rect).left(),
                scope.bottom(),
            ),
        );
        let display = |shape: &egui::epaint::ClippedShape| {
            matches!(shape.shape, egui::Shape::Mesh(_)) && gap.contains_rect(shape.clip_rect)
        };
        assert!(still.iter().any(display), "no toolbar display");
        // The eyes used to blink, and the toolbar picture to change, every 4 s.
        // A blink lasts 0.12 s, so shorter steps can't miss it.
        for _ in 0..42 {
            time += 0.1;
            let (shapes, due) = window_frame(&ctx, &mut studio, time, Vec::new());
            assert!(shapes == still, "{kind:?} moved at {time:.2} s");
            assert!(due >= Duration::from_secs(1), "{kind:?} asked for {due:?}");
        }
    }
}

/// A MIDI keyboard or an armed input keeps the audio engine open after Stop.
#[test]
fn an_open_engine_moves_nothing_while_the_song_is_stopped() {
    let (ctx, mut studio) = studio_with(BuiltinKind::June);
    let graph = studio.compiled_graph().unwrap();
    let config = DriverConfig {
        promote_realtime: false,
        ..DriverConfig::default()
    };
    let driver = studio.open_playback_route(graph, &config);
    studio.driver = Some(driver.expect("private null ALSA route"));
    let telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
    let mut time = 10.0;
    for _ in 0..20 {
        window_frame(&ctx, &mut studio, time, Vec::new());
        time += 0.15;
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < deadline, "the engine never ran cleanly");
        let gaps = telemetry.health.xruns.load(Ordering::Relaxed);
        let blocks = telemetry.callbacks.load(Ordering::Relaxed);
        let (still, _) = window_frame(&ctx, &mut studio, time, Vec::new());
        while telemetry.callbacks.load(Ordering::Relaxed) == blocks {
            assert!(Instant::now() < deadline, "the engine stands still");
            std::thread::sleep(Duration::from_millis(1));
        }
        time += 1.0;
        let (shapes, _) = window_frame(&ctx, &mut studio, time, Vec::new());
        // The status bar rightly counts a gap in the sound.
        if telemetry.health.xruns.load(Ordering::Relaxed) == gaps {
            assert!(shapes == still);
            return;
        }
    }
}

#[test]
fn small_details_move_only_with_the_song_and_where_somebody_looks() {
    let ctx = quiet_context();
    let draw = |time: f64, live: bool, focused: bool, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            events,
            focused,
            ..at(time)
        };
        let mut may_move = false;
        let output = ctx.run(input, |ctx| {
            begin_frame(ctx, live, false, false);
            may_move = lively(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                eg_empty_state(ui, EgGlyph::Crate, "empty", None);
            });
        });
        let due = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        (may_move, output.shapes, due)
    };
    let moved = || vec![egui::Event::PointerMoved(Pos2::new(5.0, 5.0))];
    draw(9.0, false, true, moved());
    for frame in 1..4 {
        draw(9.0 + f64::from(frame) / 10.0, false, true, Vec::new());
    }
    let (may_move, still, due) = draw(10.0, false, true, Vec::new());
    assert!(!may_move, "stopped");
    assert_eq!(due, Duration::MAX);
    assert!(draw(11.3, false, true, Vec::new()).1 == still);

    draw(12.0, true, true, moved());
    for frame in 1..4 {
        draw(12.0 + f64::from(frame) / 10.0, true, true, Vec::new());
    }
    let (may_move, first, due) = draw(12.5, true, true, Vec::new());
    assert!(may_move, "playing");
    assert_eq!(due, MOTION);
    let (_, second, _) = draw(13.3, true, true, Vec::new());
    assert!(
        first != still && second != first,
        "the speck of dust drifts"
    );

    let (may_move, shapes, due) = draw(13.5, true, false, Vec::new());
    assert!(!may_move, "behind another window");
    assert_eq!(due, AWAY);
    assert!(shapes == still);
    assert!(
        draw(75.0, true, true, Vec::new()).1 == still,
        "a minute after the last move"
    );
}

#[test]
fn the_cursor_in_a_text_field_does_not_blink() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut text = String::from("kick");
    let mut draw = |time: f64| {
        let output = ctx.run(at(time), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.text_edit_singleline(&mut text).request_focus();
            });
        });
        let due = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        (output.shapes, due)
    };
    for frame in 0..4 {
        draw(f64::from(frame) / 10.0);
    }
    let (first, _) = draw(1.0);
    // egui would hide it for half of every second.
    for time in [1.6, 2.1, 2.6, 3.1] {
        let (shapes, due) = draw(time);
        assert!(shapes == first, "at {time} s");
        assert_eq!(due, Duration::MAX);
    }
}

#[test]
fn a_ring_wakes_a_sleeping_window_at_once() {
    let ctx = quiet_context();
    let (asked, wakes) = mpsc::channel();
    ctx.set_request_repaint_callback(move |info| {
        let _ = asked.send(info.delay);
    });
    let wake = UiWake::default();
    wake.ring(); // Nothing listens yet.
    assert!(wake.attach(&ctx));
    assert!(!wake.clone().attach(&ctx), "one thread for all inputs");
    assert!(wakes.try_recv().is_err());
    wake.ring();
    let wait = Duration::from_secs(20);
    assert_eq!(wakes.recv_timeout(wait), Ok(Duration::ZERO));
}

#[test]
fn another_ring_interrupts_the_meter_follow_up_wait() {
    let ctx = quiet_context();
    let (asked, wakes) = mpsc::channel();
    ctx.set_request_repaint_callback(move |info| {
        let _ = asked.send(info.delay);
    });
    let wake = UiWake::default();
    wake.attach(&ctx);
    let frame = || {
        next_frame(&ctx, unfocused(), |ctx| {
            begin_frame(ctx, false, true, false)
        });
    };
    frame();
    wake.ring();
    assert_eq!(
        wakes.recv_timeout(Duration::from_secs(2)),
        Ok(Duration::ZERO)
    );
    frame();
    frame();
    while wakes.try_recv().is_ok() {}
    wake.ring(); // A second event arrives during the meter's settle window.
    assert_eq!(
        wakes.recv_timeout(Duration::from_millis(75)),
        Ok(Duration::ZERO)
    );
}
