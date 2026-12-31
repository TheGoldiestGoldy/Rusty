// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use egui::{Event, PointerButton, RawInput};

const WINDOW: Vec2 = Vec2::new(900.0, 700.0);

fn frame(
    ctx: &egui::Context,
    events: Vec<Event>,
    mut draw: impl FnMut(&mut egui::Ui),
) -> Vec<egui::epaint::Shape> {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, WINDOW)),
        events,
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| draw(ui));
    });
    output.shapes.into_iter().map(|shape| shape.shape).collect()
}

fn texts(shapes: &[egui::epaint::Shape]) -> Vec<(String, Rect)> {
    let text = |shape: &egui::epaint::Shape| match shape {
        egui::epaint::Shape::Text(text) => {
            Some((text.galley.text().to_owned(), text.visual_bounding_rect()))
        }
        _ => None,
    };
    shapes.iter().filter_map(text).collect()
}

fn place(shapes: &[egui::epaint::Shape], wanted: &str) -> Rect {
    let texts = texts(shapes);
    let found = texts.iter().find(|(text, _)| text == wanted);
    found.unwrap_or_else(|| panic!("no {wanted}: {texts:?}")).1
}

fn click(pos: Pos2, button: PointerButton) -> Vec<Event> {
    let press = |pressed| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    vec![Event::PointerMoved(pos), press(true), press(false)]
}

/// A right-click opens the menu: a head that names its target, then rows with
/// their keys lined up at the right end. The row under the pointer lights and
/// a click on it runs it and closes the menu.
#[test]
fn a_right_click_menu_names_its_target_lines_up_its_keys_and_runs_the_row() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    ctx.style_mut(|style| style.animation_time = 0.0);
    let ran = std::cell::Cell::new(0);
    let draw = |ui: &mut egui::Ui| {
        let area = Rect::from_min_size(Pos2::new(40.0, 40.0), Vec2::splat(60.0));
        let response = ui.interact(area, egui::Id::new("target"), Sense::click());
        eg_context_menu(&response, "channel", "Bass", |ui| {
            if ui
                .add(EgMenuItem::new("copy channel").keys("ctrl+c"))
                .clicked()
            {
                ran.set(ran.get() + 1);
                ui.close();
            }
            let _ = ui.add(EgMenuItem::new("rename"));
            let _ = ui.add(EgMenuItem::new("delete").keys("del"));
            eg_submenu(ui, EgMenuItem::new("colour"), |ui| {
                let _ = ui.add(EgMenuItem::new("mint"));
            });
        });
    };
    frame(&ctx, vec![], draw);
    frame(
        &ctx,
        click(Pos2::new(60.0, 60.0), PointerButton::Secondary),
        draw,
    );
    frame(&ctx, vec![], draw);
    let open = frame(&ctx, vec![], draw);
    let (kind, name) = (place(&open, "channel"), place(&open, "Bass"));
    let copy = place(&open, "copy channel");
    assert!(kind.right() < name.left() && name.bottom() < copy.top());
    assert!(
        (place(&open, "C").center().x - place(&open, "DEL").right()).abs() < 12.0,
        "caps end at one line"
    );
    assert!(!texts(&open).iter().any(|(text, _)| text == "mint"));

    let lit = |shapes: &[egui::epaint::Shape]| {
        shapes
            .iter()
            .filter(
                |shape| matches!(shape, egui::epaint::Shape::Rect(rect) if rect.fill == EG_COBALT),
            )
            .count()
    };
    assert_eq!(lit(&open), 0);
    let hover = frame(&ctx, vec![Event::PointerMoved(copy.center())], draw);
    assert_eq!(
        lit(&frame(&ctx, vec![], draw)).max(lit(&hover)),
        1,
        "only the pointer row wears the bracket"
    );
    frame(&ctx, click(copy.center(), PointerButton::Primary), draw);
    frame(&ctx, vec![], draw);
    assert_eq!(ran.get(), 1);
    let closed = frame(&ctx, vec![], draw);
    assert!(texts(&closed).is_empty(), "{:?}", texts(&closed));
}

fn clip(id: u64, bar: i64, kind: ClipKind) -> Clip {
    Clip {
        id,
        start: MusicalTime::from_ticks(bar * 4 * PPQ),
        duration: MusicalTime::from_ticks(4 * PPQ),
        kind,
        scale_override: None,
        groove: None,
        color: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
    }
}

fn song() -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.set_delete_warnings(false);
    let mut keys = Track::new(1, "Keys", TrackKind::Midi);
    keys.clips = vec![clip(10, 1, ClipKind::Midi(MidiClip::new(Vec::new())))];
    let mut vocal = Track::new(2, "Vocal", TrackKind::Audio);
    vocal.clips = vec![clip(
        20,
        1,
        ClipKind::Audio(AudioClip::new("missing.wav".into())),
    )];
    studio.project.tracks = vec![keys, vocal];
    studio.next_id = 100;
    studio.view = View::Arrangement;
    studio.history = ProjectHistory::new(&studio.project);
    // Halfway through the clips.
    studio.playhead_frame = studio.tick_to_frame(6 * PPQ);
    studio
}

/// Press a shortcut as the caps write it, in a frame of its own.
fn press(studio: &mut Studio, keys: &str) {
    let mut modifiers = egui::Modifiers::NONE;
    let mut key = None;
    for part in keys.split('+') {
        match part {
            "ctrl" => modifiers = egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
            "shift" => modifiers |= egui::Modifiers::SHIFT,
            "del" => key = Some(egui::Key::Delete),
            name => key = egui::Key::from_name(&name.to_uppercase()),
        }
    }
    let input = RawInput {
        modifiers,
        events: vec![Event::Key {
            key: key.expect("a key"),
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }],
        ..Default::default()
    };
    let ctx = eg_test_context();
    let _ = ctx.run(input, |ctx| studio.editor_shortcuts(ctx));
}

/// The row of a clip's or a channel's menu and the key on it do the same to
/// the clip or channel that is highlighted.
#[test]
fn the_key_on_a_menu_row_does_what_the_row_does() {
    type Row = (&'static str, fn(&mut Studio));
    let clip_rows: [Row; 4] = [
        ("ctrl+d", |studio| {
            studio.apply_clip_action(ClipAction::Duplicate { track: 2, clip: 20 });
        }),
        ("s", |studio| {
            studio.apply_clip_action(ClipAction::SplitAtPlayhead { track: 2, clip: 20 });
        }),
        ("r", |studio| {
            studio.apply_clip_action(ClipAction::ToggleReverse { track: 2, clip: 20 });
        }),
        ("del", |studio| {
            studio.apply_clip_action(ClipAction::Delete { track: 2, clip: 20 });
        }),
    ];
    let channel_rows: [Row; 2] = [
        ("ctrl+d", |studio| {
            studio.apply_track_action(TrackAction::DuplicateChannel(2));
        }),
        ("del", |studio| {
            studio.apply_track_action(TrackAction::Remove(2));
        }),
    ];
    let start = song().project.clone();
    let compare = |select: fn(&mut Studio), (keys, row): Row| {
        let (mut by_key, mut by_row) = (song(), song());
        for studio in [&mut by_key, &mut by_row] {
            select(studio);
        }
        press(&mut by_key, keys);
        row(&mut by_row);
        assert!(by_row.project != start, "{keys}: the row changes the song");
        assert!(by_key.project == by_row.project, "{keys}");
    };
    for row in clip_rows {
        compare(
            |studio| {
                studio.select_arrangement_clip(2, 20, false, false);
            },
            row,
        );
    }
    for row in channel_rows {
        compare(|studio| studio.click_track_header(2, false), row);
    }
}

/// Session has no playhead inside a clip, so S does nothing there.
#[test]
fn split_shows_its_key_only_where_the_key_works() {
    for can_split in [true, false] {
        let ctx = eg_test_context();
        let (mut track_action, mut clip_action) = (None, None);
        let shapes = frame(&ctx, vec![], |ui| {
            clip_context_menu(
                ui,
                ClipMenuTarget {
                    track: 1,
                    clip: 2,
                    kind: TrackKind::Midi,
                    parent: None,
                    can_split,
                    can_paste_channel: false,
                    audio_reversed: None,
                    color: None,
                    crossfade_curve: None,
                },
                &[],
                &mut track_action,
                &mut clip_action,
            );
        });
        let shown = texts(&shapes);
        assert_eq!(shown.iter().any(|(text, _)| text == "S"), can_split);
    }
}
