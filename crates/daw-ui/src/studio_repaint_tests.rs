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

#[test]
fn an_idle_detail_draws_at_thirty_frames_and_rests_when_nobody_looks() {
    let ctx = quiet_context();
    let draw = |time: f64, focused: bool, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            events,
            focused,
            ..at(time)
        };
        next_frame(&ctx, input, |ctx| {
            begin_frame(ctx, false, false, false);
            egui::CentralPanel::default().show(ctx, |ui| {
                eg_empty_state(ui, EgGlyph::Crate, "empty", None);
            });
        })
    };
    let moved = vec![egui::Event::PointerMoved(Pos2::new(5.0, 5.0))];
    draw(9.0, true, moved);
    for frame in 1..4 {
        draw(9.0 + f64::from(frame) / 10.0, true, Vec::new());
    }
    assert_eq!(draw(10.0, true, Vec::new()), Duration::from_millis(33));
    assert_eq!(draw(10.1, false, Vec::new()), Duration::MAX, "unfocused");
    assert_eq!(
        draw(75.0, true, Vec::new()),
        Duration::MAX,
        "a minute later"
    );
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
