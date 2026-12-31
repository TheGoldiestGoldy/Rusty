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

/// With several clips or channels highlighted, a row of the menu does to all of
/// them what its key does. That is also so for the rows without a key.
#[test]
fn a_menu_row_acts_on_everything_highlighted_like_its_key() {
    let several = || {
        let mut studio = song();
        let track = &mut studio.project.tracks[1];
        track.clips.push(clip(
            21,
            3,
            ClipKind::Audio(AudioClip::new("second.wav".into())),
        ));
        let mut last = Track::new(3, "Bass", TrackKind::Midi);
        last.clips = vec![clip(30, 1, ClipKind::Midi(MidiClip::new(Vec::new())))];
        studio.project.tracks.push(last);
        studio.history = ProjectHistory::new(&studio.project);
        studio
    };
    let clips = || {
        let mut studio = several();
        studio.select_arrangement_clip(1, 10, false, false);
        studio.select_arrangement_clip(2, 20, true, false);
        studio.select_arrangement_clip(3, 30, true, false);
        studio
    };
    let channels = || {
        let mut studio = several();
        studio.click_track_header(1, false);
        studio.click_track_header(3, true);
        studio
    };
    let compare = |make: &dyn Fn() -> Studio, keys, row: &dyn Fn(&mut Studio)| {
        let (mut by_key, mut by_row) = (make(), make());
        press(&mut by_key, keys);
        row(&mut by_row);
        assert!(by_key.project == by_row.project, "{keys}");
        by_row
    };
    let (track, clip) = (2, 20);
    let gone = compare(&clips, "del", &|studio| {
        studio.apply_clip_action(ClipAction::Delete { track, clip });
    });
    let left: Vec<_> = gone.project.tracks.iter().map(|t| t.clips.len()).collect();
    assert_eq!(left, [0, 1, 0]);
    let doubled = compare(&clips, "ctrl+d", &|studio| {
        studio.apply_clip_action(ClipAction::Duplicate { track, clip });
    });
    let left: Vec<_> = doubled
        .project
        .tracks
        .iter()
        .map(|t| t.clips.len())
        .collect();
    assert_eq!(left, [2, 3, 2]);
    compare(&clips, "s", &|studio| {
        studio.apply_clip_action(ClipAction::SplitAtPlayhead { track, clip });
    });
    let mut copied = clips();
    copied.apply_clip_action(ClipAction::Copy { track, clip });
    assert_eq!(copied.clip_clipboard.len(), 3);
    let color = Some(daw_core::TimelineColor::Mint);
    let mut painted = clips();
    painted.apply_clip_action(ClipAction::SetColor { track, clip, color });
    painted.apply_clip_action(ClipAction::Stretch {
        track: 1,
        clip: 10,
        factor_num: 2,
        factor_den: 1,
    });
    let tracks = &painted.project.tracks;
    let colors: Vec<_> = tracks
        .iter()
        .flat_map(|t| &t.clips)
        .map(|c| c.color)
        .collect();
    assert_eq!(colors, [color, color, None, color]);
    assert_eq!(tracks[0].clips[0].duration.ticks(), 8 * PPQ);
    assert_eq!(tracks[2].clips[0].duration.ticks(), 8 * PPQ);
    assert_eq!(tracks[1].clips[0].duration.ticks(), 4 * PPQ, "audio stays");

    let gone = compare(&channels, "del", &|studio| {
        studio.apply_track_action(TrackAction::Remove(1));
    });
    let names = |studio: &Studio| -> Vec<String> {
        let tracks = studio.project.tracks.iter();
        tracks.map(|track| track.name.clone()).collect()
    };
    assert_eq!(names(&gone), ["Vocal"]);
    let doubled = compare(&channels, "ctrl+d", &|studio| {
        studio.apply_track_action(TrackAction::DuplicateChannel(1));
    });
    let twice = ["Keys", "Keys copy", "Vocal", "Bass", "Bass copy"];
    assert_eq!(names(&doubled), twice);
    let pasted = {
        let mut studio = channels();
        studio.apply_track_action(TrackAction::CopyChannel(1));
        studio.click_track_header(3, false);
        studio.apply_track_action(TrackAction::PasteChannel(3));
        studio
    };
    let after = ["Keys", "Vocal", "Bass", "Keys copy", "Bass copy"];
    assert_eq!(names(&pasted), after, "in their order");
    let mut painted = channels();
    painted.apply_track_action(TrackAction::SetColor(1, color));
    let colors: Vec<_> = painted.project.tracks.iter().map(|t| t.color).collect();
    assert_eq!(colors, [color, None, color]);
    let mut grouped = channels();
    grouped.apply_track_action(TrackAction::NewGroup(Some(1)));
    assert_eq!(names(&grouped), ["GROUP 1", "Keys", "Bass", "Vocal"]);
    let bus = Some(grouped.project.tracks[0].id);
    let members: Vec<_> = grouped.project.tracks.iter().map(|t| t.group_id).collect();
    assert_eq!(members, [None, bus, bus, None]);
    // One only, although two are highlighted.
    let mut renamed = channels();
    renamed.apply_track_action(TrackAction::BeginRename(3));
    assert_eq!(renamed.track_rename, Some((3, "Bass".to_owned())));

    // Outside the highlighted ones only the clicked one is meant.
    let mut other = clips();
    other.apply_clip_action(ClipAction::Delete { track: 2, clip: 21 });
    let left: Vec<_> = other.project.tracks.iter().map(|t| t.clips.len()).collect();
    assert_eq!(left, [1, 1, 1]);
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
                    name: "Keys",
                    several: 1,
                    kind: TrackKind::Midi,
                    parent: None,
                    can_split,
                    can_paste_channel: false,
                    audio_reversed: None,
                    color: None,
                    crossfade_curve: None,
                    session: false,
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

/// The rows of a clip's channel submenu act on the channel, while the keys act
/// on the highlighted clip. So the submenu, opened for real, shows none.
#[test]
fn a_channel_menu_inside_a_clip_menu_shows_no_keys() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    ctx.style_mut(|style| style.animation_time = 0.0);
    let draw = |ui: &mut egui::Ui| {
        let area = Rect::from_min_size(Pos2::new(40.0, 40.0), Vec2::splat(60.0));
        let response = ui.interact(area, egui::Id::new("target"), Sense::click());
        let (mut track_action, mut clip_action) = (None, None);
        eg_context_menu(&response, "clip", "Keys", |ui| {
            clip_context_menu(
                ui,
                ClipMenuTarget {
                    track: 1,
                    clip: 2,
                    name: "Keys",
                    several: 1,
                    kind: TrackKind::Midi,
                    parent: None,
                    can_split: true,
                    can_paste_channel: true,
                    audio_reversed: None,
                    color: None,
                    crossfade_curve: None,
                    session: false,
                },
                &[],
                &mut track_action,
                &mut clip_action,
            );
        });
    };
    frame(&ctx, vec![], draw);
    let spot = Pos2::new(60.0, 60.0);
    frame(&ctx, click(spot, PointerButton::Secondary), draw);
    frame(&ctx, vec![], draw);
    let row = place(&frame(&ctx, vec![], draw), "channel");
    frame(&ctx, click(row.center(), PointerButton::Primary), draw);
    frame(&ctx, vec![], draw);
    let shown = texts(&frame(&ctx, vec![], draw));
    let find = |wanted: &str| shown.iter().find(|(text, _)| text == wanted);
    let (_, inside) = find("copy channel").unwrap_or_else(|| panic!("{shown:?}"));
    let (_, last) = find("delete channel").expect("its last row");
    let cap = |text: &str| ["CTRL", "C", "D", "V", "DEL"].contains(&text);
    let caps = |right: bool| {
        shown.iter().any(|(text, at)| {
            cap(text)
                && (at.left() > inside.left()) == right
                && (!right || at.top() >= inside.top() - 4.0 && at.bottom() <= last.bottom() + 4.0)
        })
    };
    assert!(caps(false), "the clip's own rows show theirs");
    assert!(!caps(true), "the channel's rows show none: {shown:?}");
}

/// The longest channel menu, opened in the bottom right corner of a small
/// window: every row is in the window, whole, and clear of its own keys.
#[test]
fn the_longest_menu_fits_a_small_window_and_no_row_runs_into_its_keys() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    ctx.style_mut(|style| style.animation_time = 0.0);
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0));
    let mut track = Track::new(1, "A channel with a rather long name", TrackKind::Audio);
    track.group_id = Some(2);
    let groups = [2, 3].map(|id| GroupMenuEntry {
        id,
        name: "Group".into(),
        ancestors: Vec::new(),
    });
    let draw = |events: Vec<Event>| {
        let mut action = None;
        let input = RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = ui.interact(screen, egui::Id::new("target"), Sense::click());
                eg_context_menu(&response, "channel", &track.name, |ui| {
                    track_print_menu(ui, &track, 1, &mut action);
                    track_context_menu(
                        ui,
                        ChannelMenuTarget::new(&track, &[]),
                        &groups,
                        true,
                        &mut action,
                    );
                });
            });
        });
        let row = |shape: &egui::epaint::ClippedShape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some((
                text.galley.text().to_owned(),
                text.visual_bounding_rect(),
                shape.clip_rect,
            )),
            _ => None,
        };
        output.shapes.iter().filter_map(row).collect::<Vec<_>>()
    };
    draw(vec![]);
    draw(click(Pos2::new(1270.0, 710.0), PointerButton::Secondary));
    draw(vec![]);
    let rows = draw(vec![]);
    let longest = "group this channel into new bus";
    assert!(rows.iter().any(|(text, ..)| text == longest), "{rows:?}");
    for (index, (text, place, clip)) in rows.iter().enumerate() {
        assert!(screen.contains_rect(*place), "{text} {place:?}");
        assert!(clip.contains_rect(*place), "{text} {place:?} in {clip:?}");
        for (other, beside, _) in &rows[..index] {
            assert!(!place.intersects(*beside), "{text} runs into {other}");
        }
    }
}
