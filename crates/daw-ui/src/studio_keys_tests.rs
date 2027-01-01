// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

const CTRL: Modifiers = Modifiers {
    alt: false,
    ctrl: true,
    shift: false,
    mac_cmd: false,
    command: true,
};

/// The key went down and up again before the frame, and so did Ctrl.
fn tap(key: Key, modifiers: Modifiers) -> [Event; 2] {
    [true, false].map(|pressed| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    })
}

/// One frame in which all of `events` arrive, with no key held at its end.
fn long_frame(studio: &mut Studio, events: Vec<Event>) {
    let ctx = eg_test_context();
    let input = egui::RawInput {
        focused: true,
        events,
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| {
        studio.settings_shortcuts(ctx);
        studio.editor_shortcuts(ctx);
        studio.computer_keyboard(ctx);
        studio.computer_keyboard_input(ctx);
    });
}

/// One selected clip with the playhead inside, where S cuts it.
fn song() -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    studio.computer_keyboard = false;
    let mut track = Track::new(1, "Vocal", TrackKind::Audio);
    track.clips.push(Clip {
        id: 10,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(8 * PPQ),
        kind: ClipKind::Midi(MidiClip::new(Vec::new())),
        scale_override: None,
        groove: None,
        color: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
    });
    track.kind = TrackKind::Midi;
    studio.project.tracks = vec![track];
    studio.next_id = 100;
    studio.select_arrangement_clip(1, 10, false, false);
    studio.playhead_frame = studio.tick_to_frame(4 * PPQ);
    studio.history = ProjectHistory::new(&studio.project);
    studio
}

fn clips(studio: &Studio) -> usize {
    studio.project.tracks[0].clips.len()
}

#[test]
fn ctrl_s_in_a_long_frame_saves_and_cuts_nothing() {
    let folder = std::env::temp_dir().join(format!("rustie-long-frame-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let mut studio = song();
    studio.project_path = Some(folder.join("song.rusty"));
    long_frame(&mut studio, tap(Key::S, CTRL).into());
    assert!(studio.save_job.is_some(), "{:?}", studio.error);
    studio.wait_for_save();
    assert_eq!(clips(&studio), 1);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn s_and_then_ctrl_z_in_a_long_frame_take_back_that_cut() {
    let mut studio = song();
    studio.project.tracks[0].volume = 0.5;
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    let steps = studio.history.undo_len();
    let mut keys: Vec<_> = tap(Key::S, Modifiers::NONE).into();
    keys.extend(tap(Key::Z, CTRL));
    long_frame(&mut studio, keys);
    assert!(studio.save_job.is_none());
    assert_eq!(clips(&studio), 1, "the cut is taken back");
    assert_eq!(studio.project.tracks[0].volume, 0.5, "nothing older is");
    assert_eq!(studio.history.undo_len(), steps);
    long_frame(&mut studio, tap(Key::Z, CTRL | Modifiers::SHIFT).into());
    assert_eq!(clips(&studio), 2, "the cut was made");
}

#[test]
fn ctrl_letters_in_a_long_frame_leave_the_typing_keyboard_alone() {
    let mut studio = song();
    studio.computer_keyboard = true;
    let before = (studio.keyboard_octave, studio.computer_velocity);
    for key in [Key::Z, Key::X, Key::C, Key::V] {
        long_frame(&mut studio, tap(key, CTRL).into());
        let after = (studio.keyboard_octave, studio.computer_velocity);
        assert_eq!(after, before, "{key:?}");
    }
    long_frame(&mut studio, tap(Key::X, Modifiers::NONE).into());
    assert_eq!(studio.keyboard_octave, before.0 + 1, "a plain X still does");
}

#[test]
fn a_comma_pressed_with_ctrl_in_a_long_frame_opens_the_settings() {
    let mut studio = song();
    long_frame(&mut studio, tap(Key::Comma, CTRL).into());
    assert!(studio.settings.open);
}

/// Ctrl+V can come in twice, as a key and as a clipboard event. It is still
/// one press, and a second Ctrl+V is another one.
#[test]
fn a_clipboard_key_and_its_event_are_one_press() {
    let ctx = egui::Context::default();
    let paste = || Event::Paste("rusty clips".into());
    let mut events = vec![paste()];
    events.extend(tap(Key::V, CTRL));
    events.extend(tap(Key::V, CTRL));
    events.push(paste());
    let count = events.len();
    let mut runs = Vec::new();
    let input = egui::RawInput {
        events,
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| {
        each_key_press(ctx, |ctx| {
            runs.push(ctx.input(|input| (input.events.len(), input.modifiers)));
        });
        assert_eq!(ctx.input(|input| input.events.len()), count, "none is lost");
        assert_eq!(ctx.input(|input| input.modifiers), Modifiers::NONE);
    });
    assert_eq!(runs, [(3, CTRL), (3, CTRL)]);
}

fn held_s(modifiers: Modifiers) -> Event {
    Event::Key {
        key: Key::S,
        physical_key: None,
        pressed: true,
        repeat: true,
        modifiers,
    }
}

/// Ctrl+S, and Ctrl comes up before S: the key goes on repeating as a plain S.
#[test]
fn an_s_still_held_after_ctrl_s_cuts_nothing() {
    let ctx = eg_test_context();
    let frame = |studio: &mut Studio, events| {
        let input = egui::RawInput {
            focused: true,
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| studio.editor_shortcuts(ctx));
    };
    let [down, up] = tap(Key::S, CTRL);
    // In one long frame, and then in frames of their own.
    let mut studio = song();
    studio.read_only = Some("a test".into());
    studio.project_path = Some(PathBuf::from("/nowhere/song.rusty"));
    let long = vec![down.clone(), held_s(CTRL), held_s(Modifiers::NONE)];
    frame(&mut studio, long);
    assert_eq!(clips(&studio), 1, "in the same frame");
    assert!(studio.error.take().is_some(), "that was a save");
    frame(&mut studio, vec![held_s(Modifiers::NONE)]);
    assert_eq!(clips(&studio), 1, "in the next frame");
    frame(&mut studio, vec![up]);

    // Holding Ctrl+S is one press.
    frame(&mut studio, vec![down]);
    assert!(studio.error.take().is_some());
    frame(&mut studio, vec![held_s(CTRL)]);
    assert_eq!(studio.error, None, "a held key asks for no other save");
}

#[test]
fn repeats_join_a_press_only_with_the_same_modifiers() {
    let ctx = egui::Context::default();
    let [down, _] = tap(Key::S, CTRL);
    let events = vec![
        down,
        held_s(CTRL),
        held_s(Modifiers::NONE),
        held_s(Modifiers::NONE),
    ];
    let mut runs = Vec::new();
    let input = egui::RawInput {
        events,
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| {
        each_key_press(ctx, |ctx| {
            runs.push(ctx.input(|input| (input.events.len(), input.modifiers)));
        });
    });
    assert_eq!(runs, [(2, CTRL), (2, Modifiers::NONE)]);
}

/// The app's order in a frame: the shortcuts, then what is drawn. The song
/// has one change that Ctrl+Z can take back.
struct Desk {
    ctx: egui::Context,
    studio: Studio,
    before: f32,
}

type Draw<'a> = &'a mut dyn FnMut(&mut Studio, &egui::Context);

impl Desk {
    fn new(prepare: impl FnOnce(&mut Studio)) -> Self {
        let mut studio = song();
        prepare(&mut studio);
        studio.history = ProjectHistory::new(&studio.project);
        let before = studio.project.tracks[0].volume;
        assert_ne!(before, 0.5);
        studio.project.tracks[0].volume = 0.5;
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        Self {
            ctx: eg_test_context(),
            studio,
            before,
        }
    }

    fn frame(&mut self, modifiers: Modifiers, events: Vec<Event>, draw: Draw) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 720.0))),
            focused: true,
            modifiers,
            events,
            ..Default::default()
        };
        let studio = &mut self.studio;
        let _ = self.ctx.run(input, |ctx| {
            studio.editor_shortcuts(ctx);
            draw(studio, ctx);
        });
    }

    fn idle(&mut self, draw: Draw) {
        self.frame(Modifiers::NONE, Vec::new(), draw);
    }

    fn click(&mut self, pos: Pos2, draw: Draw) {
        for pressed in [true, false] {
            let button = Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.frame(
                Modifiers::NONE,
                vec![Event::PointerMoved(pos), button],
                draw,
            );
        }
        self.idle(draw);
    }

    /// Press Ctrl+Z, and say whether the change of the song was taken back.
    fn ctrl_z_reaches_the_song(&mut self, draw: Draw) -> bool {
        self.frame(CTRL, tap(Key::Z, CTRL).into(), draw);
        self.idle(draw);
        self.studio.project.tracks[0].volume == self.before
    }

    fn typing(&self) -> bool {
        text_field_has_keyboard(&self.ctx)
    }
}

/// Draw one widget in the middle of the window and remember where it is.
fn alone(ctx: &egui::Context, add: impl FnOnce(&mut egui::Ui) -> egui::Response) {
    egui::CentralPanel::default().show(ctx, |ui| {
        let response = add(ui);
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("alone"), (response.id, response.rect)));
    });
}

fn alone_at(desk: &Desk) -> (egui::Id, Rect) {
    let found = desk.ctx.data(|data| data.get_temp(egui::Id::new("alone")));
    found.unwrap()
}

/// While he types a name, Ctrl+Z belongs to the words.
#[test]
fn ctrl_z_stays_in_a_name_field() {
    let mut desk = Desk::new(|studio| {
        studio.project.markers = vec![daw_core::Marker {
            id: 1,
            at: MusicalTime::ZERO,
            name: "Climb".into(),
            color: daw_core::TimelineColor::Ember,
        }];
    });
    desk.studio.marker_rename = Some((1, "Climb".into()));
    let draw: Draw = &mut |studio, ctx| studio.draw_marker_rename_window(ctx);
    desk.idle(draw);
    desk.idle(draw);
    assert!(desk.typing(), "the name field has the keyboard");
    assert!(!desk.ctrl_z_reaches_the_song(draw));
    assert!(desk.studio.marker_rename.is_some(), "still typing");
}

/// The same in the search field of the library, reached with Ctrl+F.
#[test]
fn ctrl_z_stays_in_a_search_field() {
    let mut desk = Desk::new(|studio| studio.browser_ready = true);
    let draw: Draw = &mut |studio, ctx| studio.studio_browser(ctx);
    desk.idle(draw);
    desk.frame(CTRL, tap(Key::F, CTRL).into(), draw);
    desk.idle(draw);
    let search = egui::Id::new("source_search");
    assert!(desk.ctx.memory(|memory| memory.has_focus(search)));
    assert!(desk.typing(), "the search field has the keyboard");
    assert!(!desk.ctrl_z_reaches_the_song(draw));
}

/// A number box that was clicked is a text field until Enter. Every number
/// box of Rusty is this widget of egui.
#[test]
fn ctrl_z_stays_in_a_number_box() {
    let mut desk = Desk::new(|_| {});
    let mut number = 4.0;
    let draw: Draw = &mut |_, ctx| alone(ctx, |ui| ui.add(egui::DragValue::new(&mut number)));
    desk.idle(draw);
    desk.click(alone_at(&desk).1.center(), draw);
    assert!(desk.typing(), "the number box has the keyboard");
    assert!(!desk.ctrl_z_reaches_the_song(draw));
}

/// A knob reached with Tab has the keyboard and types nothing.
#[test]
fn ctrl_z_reaches_the_song_from_a_focused_knob() {
    let mut desk = Desk::new(|_| {});
    let mut value = 0.3;
    let draw: Draw = &mut |_, ctx| alone(ctx, |ui| eg_knob(ui, &mut value, 40.0, false));
    desk.idle(draw);
    let knob = alone_at(&desk).0;
    desk.ctx.memory_mut(|memory| memory.request_focus(knob));
    desk.idle(draw);
    assert!(desk.ctx.memory(|memory| memory.has_focus(knob)));
    assert!(desk.ctx.wants_keyboard_input() && !desk.typing());
    assert!(desk.ctrl_z_reaches_the_song(draw));
}

/// A row that takes the keyboard when it is clicked, as the rows of the
/// songs to recover do.
#[test]
fn ctrl_z_reaches_the_song_from_a_focused_list_row() {
    let mut desk = Desk::new(|_| {});
    let draw: Draw = &mut |_, ctx| {
        alone(ctx, |ui| {
            let row = ui.selectable_label(true, "yesterday's song");
            if row.clicked() {
                row.request_focus();
            }
            row
        })
    };
    desk.idle(draw);
    let (row, at) = alone_at(&desk);
    desk.click(at.center(), draw);
    assert!(desk.ctx.memory(|memory| memory.has_focus(row)));
    assert!(desk.ctx.wants_keyboard_input() && !desk.typing());
    assert!(desk.ctrl_z_reaches_the_song(draw));
}

/// A click in the library gives its list the arrow keys. Undo is not one of
/// its keys.
#[test]
fn ctrl_z_reaches_the_song_after_a_click_in_the_library() {
    let mut desk = Desk::new(|studio| studio.browser_ready = true);
    desk.studio.library.focus_requested = true;
    let draw: Draw = &mut |studio, ctx| studio.studio_browser(ctx);
    desk.idle(draw);
    desk.idle(draw);
    assert!(
        desk.ctx
            .memory(|memory| memory.has_focus(library_keyboard_id()))
    );
    assert!(desk.ctx.wants_keyboard_input() && !desk.typing());
    assert!(desk.ctrl_z_reaches_the_song(draw));
}

/// Redo takes the same way as undo: Ctrl+Y and Ctrl+Shift+Z reach the song
/// from a focused knob, and stay in a number box.
#[test]
fn redo_follows_the_rule_of_undo() {
    let again = CTRL | Modifiers::SHIFT;
    let mut desk = Desk::new(|_| {});
    let mut value = 0.3;
    let draw: Draw = &mut |_, ctx| alone(ctx, |ui| eg_knob(ui, &mut value, 40.0, false));
    desk.idle(draw);
    let knob = alone_at(&desk).0;
    desk.ctx.memory_mut(|memory| memory.request_focus(knob));
    desk.idle(draw);
    for (modifiers, key) in [(CTRL, Key::Y), (again, Key::Z)] {
        assert!(desk.ctrl_z_reaches_the_song(draw));
        desk.frame(modifiers, tap(key, modifiers).into(), draw);
        let volume = desk.studio.project.tracks[0].volume;
        assert_eq!(volume, 0.5, "{key:?} redoes from the knob");
    }

    let mut desk = Desk::new(|_| {});
    desk.studio.history_step(false);
    let mut number = 4.0;
    let draw: Draw = &mut |_, ctx| alone(ctx, |ui| ui.add(egui::DragValue::new(&mut number)));
    desk.idle(draw);
    desk.click(alone_at(&desk).1.center(), draw);
    assert!(desk.typing(), "the number box has the keyboard");
    for (modifiers, key) in [(CTRL, Key::Y), (again, Key::Z)] {
        desk.frame(modifiers, tap(key, modifiers).into(), draw);
        desk.idle(draw);
        let volume = desk.studio.project.tracks[0].volume;
        assert_eq!(volume, desk.before, "{key:?} stays in the number box");
    }
}
