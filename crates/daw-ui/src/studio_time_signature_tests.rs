// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn time_signature_editor_frame(
    ctx: &egui::Context,
    studio: &mut Studio,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(980.0, 900.0))),
            events,
            ..Default::default()
        },
        |ctx| {
            studio.editor_shortcuts(ctx);
            studio.studio_transport(ctx);
        },
    )
}

fn key_event(key: egui::Key, pressed: bool) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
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
fn time_signature_keyboard_focus_scrolls_to_each_option_before_selecting() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = Studio::with_sample_rate(48_000);
    time_signature_editor_frame(&ctx, &mut studio, vec![]);
    time_signature_editor_frame(&ctx, &mut studio, vec![]);

    let picker = ctx
        .read_response(egui::Id::new("time_signature_picker"))
        .expect("time signature picker");
    let popup_id = egui::Id::new(TIME_SIGNATURE_POPUP);
    ctx.memory_mut(|memory| memory.request_focus(picker.id));
    time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Enter, true)]);
    time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Enter, false)]);
    assert!(egui::Popup::is_id_open(&ctx, popup_id));

    let mut reached_last_option = false;
    for tab in 1..=210 {
        time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Tab, true)]);
        assert!(
            studio.view == View::Arrangement,
            "Tab {tab} stays in Arrangement"
        );
        time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Tab, false)]);
        // The scroll area applies focus scrolling after laying out this pass.
        let output = time_signature_editor_frame(&ctx, &mut studio, vec![]);
        let focused = ctx
            .memory(|memory| memory.focused())
            .and_then(|id| ctx.read_response(id))
            .expect("Tab moves keyboard focus");
        if focused.layer_id.id != popup_id {
            continue;
        }
        assert!(
            focused.interact_rect.contains_rect(focused.rect),
            "after Tab {tab}, focused option {focused:?} must scroll fully into view before activation"
        );
        reached_last_option = output.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, egui::epaint::Shape::Text(text)
                if text.galley.text() == "32/32"
                    && focused.rect.contains(text.visual_bounding_rect().center())
                    && clipped.clip_rect.contains(text.visual_bounding_rect().center()))
        });
        if reached_last_option {
            break;
        }
    }
    assert!(
        reached_last_option,
        "Tab can reach the last supported meter"
    );
    assert_eq!(studio.opening_time_signature(), TimeSignature::default());
    time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Enter, true)]);
    assert_eq!(
        studio.opening_time_signature(),
        TimeSignature::new(32, 32).unwrap()
    );
    assert!(!egui::Popup::is_id_open(&ctx, popup_id));
}

/// Tab and Space work inside the picker. With no choice reached, Space stops a
/// song that plays, as behind everything else that is open (D045).
#[test]
fn time_signature_popup_keeps_tab_and_a_reached_choice_keeps_space() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = Studio::with_sample_rate(48_000);
    time_signature_editor_frame(&ctx, &mut studio, vec![]);
    time_signature_editor_frame(&ctx, &mut studio, vec![]);
    let picker = ctx
        .read_response(egui::Id::new("time_signature_picker"))
        .expect("time signature picker");
    let popup_id = egui::Id::new(TIME_SIGNATURE_POPUP);
    let at = picker.rect.center();
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let open = |studio: &mut Studio| {
        let moved = egui::Event::PointerMoved(at);
        time_signature_editor_frame(&ctx, studio, vec![moved, button(true)]);
        time_signature_editor_frame(&ctx, studio, vec![button(false)]);
        assert!(egui::Popup::is_id_open(&ctx, popup_id));
    };
    open(&mut studio);

    // Cover global shortcuts before any focus target in the popup has claimed them.
    let clear_focus = || {
        ctx.memory_mut(|memory| {
            if let Some(id) = memory.focused() {
                memory.surrender_focus(id);
            }
        })
    };
    clear_focus();
    time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Tab, true)]);
    assert!(
        studio.view == View::Arrangement,
        "Tab stays in Arrangement while the picker is open"
    );
    time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Tab, false)]);
    clear_focus();
    studio.playing = true;
    time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Space, true)]);
    assert!(!studio.playing, "Space stops the song: no choice has it");
    time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Space, false)]);
    assert!(
        egui::Popup::is_id_open(&ctx, popup_id),
        "the picker stays open"
    );
    assert_eq!(studio.opening_time_signature(), TimeSignature::default());

    // Tab passes over the ground of the menu: nothing is lit there.
    let ground = popup_id.with("move");
    for press in 1..=210 {
        time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Tab, true)]);
        time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Tab, false)]);
        time_signature_editor_frame(&ctx, &mut studio, vec![]);
        let focused = ctx.memory(|memory| memory.focused());
        assert_ne!(focused, Some(ground), "Tab press {press}");
    }
    // The ground can have the keyboard all the same. That is no choice.
    ctx.memory_mut(|memory| memory.request_focus(ground));
    time_signature_editor_frame(&ctx, &mut studio, vec![]);
    time_signature_editor_frame(&ctx, &mut studio, vec![]);
    assert_eq!(ctx.memory(|memory| memory.focused()), Some(ground));
    studio.playing = true;
    time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Space, true)]);
    assert!(!studio.playing, "Space stops the song from the ground");
    time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Space, false)]);
    assert!(egui::Popup::is_id_open(&ctx, popup_id));
    assert_eq!(studio.opening_time_signature(), TimeSignature::default());

    // A choice that he reached with Tab keeps Space: it is picked.
    studio.playing = true;
    let reached = (1..=210).any(|_| {
        time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Tab, true)]);
        time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Tab, false)]);
        let output = time_signature_editor_frame(&ctx, &mut studio, vec![]);
        let choice = ctx
            .memory(|memory| memory.focused())
            .and_then(|id| ctx.read_response(id))
            // All choices lie in the ground.
            .filter(|response| response.layer_id.id == popup_id && response.id != ground);
        choice.is_some_and(|choice| {
            output.shapes.iter().any(|clipped| {
                matches!(&clipped.shape, egui::epaint::Shape::Text(text)
                    if text.galley.text() == "3/4"
                        && choice.rect.contains(text.visual_bounding_rect().center()))
            })
        })
    });
    assert!(reached, "Tab reaches 3/4");
    time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Space, true)]);
    time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Space, false)]);
    assert_eq!(
        studio.opening_time_signature(),
        TimeSignature::new(3, 4).unwrap(),
        "Space picks the choice"
    );
    assert!(studio.playing, "and the song goes on");
    assert!(!egui::Popup::is_id_open(&ctx, popup_id));

    open(&mut studio);
    time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Escape, true)]);
    time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Escape, false)]);
    assert!(!egui::Popup::is_id_open(&ctx, popup_id));
    assert!(!ctx.wants_keyboard_input());
    time_signature_editor_frame(&ctx, &mut studio, vec![key_event(egui::Key::Tab, true)]);
    assert!(
        studio.view == View::Session,
        "plain Tab switches outside the popup"
    );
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
