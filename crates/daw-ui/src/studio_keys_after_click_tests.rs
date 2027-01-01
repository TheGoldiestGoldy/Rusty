// SPDX-License-Identifier: GPL-3.0-or-later
// Which keys still work right after a click that gives a widget the keyboard.

use super::*;

const SOUND: &str = "/nowhere/kick.wav";

/// A drum rack with an effect and one selected clip of two bars, and one sound
/// in the library.
fn song() -> App {
    let mut app = App::new(TrackKind::Midi, |track| {
        track.instrument = Some(BuiltinInstrument::drum_rack(default_drum_rack()));
        track.effects.push(effect(BuiltinEffectKind::Eq3, 11));
        track.clips.push(Clip {
            id: 20,
            start: MusicalTime::from_ticks(4 * PPQ),
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Midi(MidiClip::default()),
            scale_override: None,
            groove: None,
            color: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
        });
    });
    let studio = &mut app.studio;
    studio.browser_ready = true;
    studio.browser_section = BrowserSection::Samples;
    studio.library.auto_preview = false;
    studio.sample_paths = vec![PathBuf::from(SOUND)];
    studio.playhead_frame = studio.tick_to_frame(8 * PPQ);
    studio.select_arrangement_clip(TRACK, 20, false, false);
    studio.history = ProjectHistory::new(&studio.project);
    app.wait(0.5);
    app
}

fn click_sound(app: &mut App) {
    let row = app.text("kick.wav").center();
    app.click(row);
    app.wait(0.1);
    assert!(
        app.ctx
            .memory(|memory| memory.has_focus(library_keyboard_id())),
        "the library has the keys"
    );
}

type Click = (&'static str, fn(&mut App));

/// Each leaves a widget with the keyboard.
fn clicks() -> [Click; 3] {
    [
        ("a library sound", click_sound),
        ("a drum pad", |app| app.click_pad(3)),
        ("the grip of a device", App::focus_grip),
    ]
}

fn after_each_click(mut check: impl FnMut(&str, &mut App)) {
    for (what, click) in clicks() {
        let mut app = song();
        click(&mut app);
        assert!(app.ctx.wants_keyboard_input(), "{what}");
        let lane = app.channel_volume() + Vec2::new(900.0, 0.0);
        app.events(vec![Event::PointerMoved(lane)]);
        check(what, &mut app);
    }
}

fn clip_start(app: &App) -> Option<i64> {
    let clips = &app.studio.project.tracks[0].clips;
    clips.first().map(|clip| clip.start.ticks())
}

#[test]
fn space_is_the_transport_after_a_click_on_a_widget() {
    after_each_click(|what, app| {
        app.studio.playing = true;
        app.tap(Key::Space, Modifiers::NONE);
        assert!(!app.studio.playing, "{what}");
        assert!(!app.studio.factory.previewer.is_active(), "{what}");
    });
    // The song plays and the pointer is still on the sound.
    let mut app = song();
    click_sound(&mut app);
    app.studio.playing = true;
    app.tap(Key::Space, Modifiers::NONE);
    assert!(!app.studio.playing);
}

#[test]
fn letters_and_ctrl_shortcuts_reach_the_song_after_a_click_on_a_widget() {
    after_each_click(|what, app| {
        app.tap(Key::M, Modifiers::NONE);
        assert_eq!(app.studio.project.markers.len(), 1, "{what}: M");
        app.undo();
        assert!(app.studio.project.markers.is_empty(), "{what}: Ctrl+Z");
        app.tap(Key::L, Modifiers::NONE);
        assert!(app.studio.project.arrangement_loop.is_some(), "{what}: L");
        app.tap(Key::Tab, Modifiers::NONE);
        assert!(app.studio.view == View::Session, "{what}: Tab");
    });
    after_each_click(|what, app| {
        app.studio.edit_focus = EditFocus::Clips;
        app.tap(Key::D, Modifiers::COMMAND);
        let clips = app.studio.project.tracks[0].clips.len();
        assert_eq!(clips, 2, "{what}: Ctrl+D");
    });
}

/// He looks at the sound that is lit. The selected clip can be out of view.
#[test]
fn delete_after_a_click_in_the_library_deletes_nothing_and_says_so() {
    for (key, with) in [
        (Key::Delete, Modifiers::NONE),
        (Key::Backspace, Modifiers::NONE),
        (Key::X, Modifiers::COMMAND),
    ] {
        let mut app = song();
        click_sound(&mut app);
        let before = app.studio.project.clone();
        app.tap(key, with);
        assert!(app.studio.project == before, "{key:?}");
        assert!(app.studio.status.starts_with("delete ignored"), "{key:?}");
    }
}

#[test]
fn delete_removes_the_pad_or_the_device_that_was_clicked() {
    let mut app = song();
    app.click_pad(3);
    let before = app.studio.project.clone();
    app.tap(Key::Delete, Modifiers::NONE);
    assert!(app.studio.project != before, "the pad");
    assert!(clip_start(&app).is_some(), "and not the clip");

    let mut app = song();
    app.focus_grip();
    app.tap(Key::Delete, Modifiers::NONE);
    assert!(app.studio.project.tracks[0].effects.is_empty());
    assert!(clip_start(&app).is_some());
}

/// The library and a grip use the arrows, the pads do not.
#[test]
fn arrow_keys_stay_with_a_widget_that_uses_them() {
    after_each_click(|what, app| {
        let before = clip_start(app);
        app.tap(Key::ArrowRight, Modifiers::NONE);
        app.wait(0.1);
        let moved = clip_start(app) != before;
        assert_eq!(moved, what == "a drum pad", "{what}");
        assert!(app.ctx.wants_keyboard_input(), "{what} keeps the keyboard");
    });
}

/// He walks through the list with the arrows: now Space plays what is lit.
#[test]
fn space_stays_with_the_library_once_he_uses_its_arrows() {
    let mut app = song();
    click_sound(&mut app);
    let lane = app.channel_volume() + Vec2::new(900.0, 0.0);
    app.events(vec![Event::PointerMoved(lane)]);
    app.tap(Key::ArrowDown, Modifiers::NONE);
    app.studio.playing = true;
    app.tap(Key::Space, Modifiers::NONE);
    assert!(app.studio.playing, "the cue does not stop the song");
}

#[test]
fn the_pads_keep_their_letters() {
    let mut app = song();
    app.click_pad(3);
    app.tap(Key::S, Modifiers::NONE);
    assert_eq!(app.studio.drum_ui.selected_pad, 5, "S plays a pad");
    assert_eq!(
        app.studio.project.tracks[0].clips.len(),
        1,
        "and cuts nothing"
    );
}

/// Reached with Tab, a button takes Space. Letters still reach the song.
#[test]
fn space_stays_with_a_button_that_was_reached_with_tab() {
    let mut app = song();
    let lane = app.channel_volume() + Vec2::new(900.0, 0.0);
    app.click(lane);
    app.wait(1.0);
    app.tap(Key::Tab, Modifiers::NONE);
    app.tap(Key::Tab, Modifiers::NONE);
    app.wait(0.1);
    assert!(app.ctx.wants_keyboard_input(), "Tab reached a widget");
    assert!(!text_field_has_keyboard(&app.ctx));
    app.studio.playing = true;
    app.tap(Key::Space, Modifiers::NONE);
    assert!(app.studio.playing);
    // The first Tab also went to Session.
    app.studio.view = View::Arrangement;
    app.tap(Key::M, Modifiers::NONE);
    assert_eq!(app.studio.project.markers.len(), 1);
}

#[test]
fn a_text_field_keeps_every_key() {
    let mut app = song();
    let typed = |app: &mut App| {
        app.studio.playing = true;
        for key in [Key::Space, Key::M, Key::L, Key::Delete, Key::ArrowRight] {
            app.tap(key, Modifiers::NONE);
        }
        app.tap(Key::D, Modifiers::COMMAND);
        assert!(app.studio.playing);
    };
    let before = app.studio.project.clone();
    app.tap(Key::F, Modifiers::COMMAND);
    app.wait(0.1);
    assert!(text_field_has_keyboard(&app.ctx), "the search field");
    typed(&mut app);
    assert!(app.studio.project == before);
    // Ctrl+F and the first letter in one slow frame.
    let mut app = song();
    app.step(
        Modifiers::NONE,
        vec![
            key_event(Key::F, true, false, Modifiers::COMMAND),
            key_event(Key::F, false, false, Modifiers::COMMAND),
            key_event(Key::M, true, false, Modifiers::NONE),
        ],
    );
    assert!(app.studio.project.markers.is_empty());
}

/// A number box becomes a text field one frame after the click.
#[test]
fn a_key_right_after_a_click_on_a_number_box_is_not_for_the_song() {
    let mut app = clip_editor();
    let gain = app.text("clip gain").right_center() + Vec2::new(24.0, 0.0);
    let before = app.studio.project.clone();
    app.click(gain);
    app.tap(Key::Delete, Modifiers::NONE);
    app.tap(Key::M, Modifiers::NONE);
    assert!(app.studio.project == before);
}

/// A menu in front keeps the keys, also from a widget that has the keyboard.
#[test]
fn keys_do_not_reach_the_song_behind_a_menu() {
    let mut app = song();
    let file = app.text("FILE").center();
    app.click(file);
    app.wait(0.1);
    assert!(egui::Popup::is_any_open(&app.ctx));
    app.ctx
        .memory_mut(|memory| memory.request_focus(library_keyboard_id()));
    app.wait(0.1);
    app.tap(Key::M, Modifiers::NONE);
    assert!(app.studio.project.markers.is_empty());
}

// ---- what is in front

type Front = (&'static str, fn(&mut App));

/// Each opens what it says. Enter is theirs in the first group: it answers.
fn fronts_with_an_answer() -> Vec<Front> {
    vec![
        ("remove channel", |app| {
            app.studio.track_delete = vec![TRACK];
        }),
        ("delete clip", |app| {
            app.studio.clip_delete = vec![(TRACK, 20)];
        }),
        ("note tool", |app| {
            let tool = PianoToolDialog::Transform(PianoTool::Glue);
            app.studio.detail = Detail::Clip;
            app.studio.piano_tool_dialog = Some((20, tool));
        }),
        ("new from template", |app| app.studio.templates.open_new()),
        ("slice", |app| {
            let target = SliceTarget::Sample(PathBuf::from(SOUND));
            app.studio.slice_dialog = Some(SliceDialog::new(target));
        }),
    ]
}

fn fronts() -> Vec<Front> {
    vec![
        ("unsaved work, new project", |app| {
            app.studio.new_project_prompt = Some(NewProjectTarget::Blank);
        }),
        ("unsaved work, closing", |app| {
            app.studio.recovery.set_closing(Closing::Asking);
        }),
        ("rename channel", |app| {
            app.studio.track_rename = Some((TRACK, "T".into()));
        }),
        ("plug-in manager", |app| {
            app.studio.plugin_manager.open = true
        }),
        ("plug-in tools", |app| {
            app.studio.plugin_windows.tools = true
        }),
        ("insert plug-in", |app| {
            app.studio.plugin_windows.picker = true;
        }),
        ("settings", |app| app.studio.settings.open = true),
        ("a window that no list names", |app| {
            app.unlisted_window = true
        }),
        ("file menu", |app| open_menu(app, "FILE")),
        ("edit menu", |app| open_menu(app, "EDIT")),
        ("view menu", |app| open_menu(app, "VIEW")),
        ("right-click menu of a channel", |app| {
            let head = egui::Id::new(("arrangement_track_head", TRACK));
            let pos = app.ctx.read_response(head).unwrap().rect.max - Vec2::new(12.0, 6.0);
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            app.events(vec![Event::PointerMoved(pos), button(true)]);
            app.events(vec![button(false)]);
        }),
    ]
}

fn open_menu(app: &mut App, name: &str) {
    let menu = app.text(name).center();
    app.click(menu);
}

fn open(app: &mut App, (what, open): Front) {
    if !app.studio.something_in_front(&app.ctx) {
        open(app);
        app.wait(0.1);
        assert!(app.studio.something_in_front(&app.ctx), "{what} is open");
    }
}

/// The MUTE key of the channel.
fn mute(app: &mut App) -> egui::Id {
    button(app, "M")
}

fn button(app: &mut App, legend: &str) -> egui::Id {
    let on_it = app.text(legend).center();
    app.events(vec![Event::PointerMoved(on_it)]);
    app.events(vec![]);
    let under = app
        .ctx
        .viewport(|view| view.interact_widgets.hovered.clone());
    let clickable = under.into_iter().find(|id| {
        let response = app.ctx.read_response(*id);
        response.is_some_and(|response| response.sense.senses_click())
    });
    clickable.unwrap_or_else(|| panic!("no button {legend:?}"))
}

/// As if he had walked there with Tab some time ago.
fn walk_to(app: &mut App, widget: egui::Id) {
    app.ctx.memory_mut(|memory| memory.request_focus(widget));
    app.events(vec![]);
}

fn focused_widget(app: &App) -> Option<egui::Id> {
    app.ctx.memory(|memory| memory.focused())
}

/// What no key may change behind a window.
fn state(app: &App) -> impl PartialEq + std::fmt::Debug + use<> {
    let studio = &app.studio;
    let markers = MarkerUiState::load(&app.ctx);
    (
        (studio.project.clone(), studio.history.undo_len()),
        (studio.playing, studio.playhead_frame, studio.snap),
        (studio.view == View::Arrangement, studio.selected_clip),
        (studio.selected_track, studio.drum_ui.selected_pad),
        (markers.show, markers.selected),
        (studio.computer_keyboard, studio.keyboard_held.len()),
        studio.factory.previewer.is_active(),
    )
}

fn plain_keys() -> Vec<Key> {
    use Key::*;
    vec![
        Space, Delete, Backspace, ArrowLeft, ArrowRight, ArrowUp, ArrowDown, Home, End, PageUp,
        PageDown, F2, F4, F6, A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W,
        X, Y, Z, Num0, Num1, Num2, Num3, Num4, Num5, Num6, Num7, Num8, Num9, Comma, Period, Plus,
        Minus, Equals, Tab, Escape,
    ]
}

/// The whole keyboard in one slow frame: plain, with Shift, with Ctrl and with
/// both. Without the keys that do not touch the song: save, settings and help.
fn whole_keyboard(enter: bool) -> Vec<Event> {
    let mut events = Vec::new();
    for with in [
        Modifiers::NONE,
        Modifiers::SHIFT,
        Modifiers::COMMAND,
        Modifiers::COMMAND | Modifiers::SHIFT,
    ] {
        let enter = enter.then_some(Key::Enter);
        for key in enter.into_iter().chain(plain_keys()) {
            if with.command && matches!(key, Key::S | Key::M | Key::Comma) {
                continue;
            }
            events.push(key_event(key, true, false, with));
            events.push(key_event(key, false, false, with));
        }
    }
    events
}

/// Every window, menu and question, and every key. egui itself presses the
/// widget that has the keyboard, so MUTE, the grip, the pads and the library
/// have it in turn.
#[test]
fn no_key_changes_the_song_behind_anything_open() {
    let answering = fronts_with_an_answer()
        .into_iter()
        .map(|front| (front, false));
    let others = fronts().into_iter().map(|front| (front, true));
    for (front, enter) in answering.chain(others) {
        let what = front.0;
        let mut app = song();
        let mut behind = vec![None, Some(mute(&mut app)), Some(library_keyboard_id())];
        app.click_pad(3);
        behind.push(focused_widget(&app));
        app.focus_grip();
        behind.push(focused_widget(&app));
        for (index, widget) in behind.into_iter().enumerate() {
            open(&mut app, front);
            if let Some(widget) = widget {
                walk_to(&mut app, widget);
            }
            let before = state(&app);
            app.events(whole_keyboard(enter));
            app.wait(1.0);
            assert!(state(&app) == before, "{what}, focus {index}");
        }
        // One key after the other, each with MUTE behind the window: for one
        // question, one menu, Settings and a window.
        let kinds = [
            "remove channel",
            "file menu",
            "settings",
            "a window that no list names",
        ];
        if !kinds.contains(&what) {
            continue;
        }
        let mute = mute(&mut app);
        for key in plain_keys() {
            open(&mut app, front);
            walk_to(&mut app, mute);
            let before = state(&app);
            app.tap(key, Modifiers::NONE);
            app.wait(0.1);
            assert!(state(&app) == before, "{what}, {key:?}");
        }
    }
}

/// The counter-check: with nothing open the same keys do their work.
#[test]
fn the_same_keys_work_with_nothing_open() {
    for key in [
        Key::Space,
        Key::Delete,
        Key::ArrowRight,
        Key::Home,
        Key::M,
        Key::L,
        Key::Q,
        Key::K,
        Key::F6,
        Key::Tab,
    ] {
        let mut app = song();
        app.studio.playing = key == Key::Space;
        let before = state(&app);
        app.tap(key, Modifiers::NONE);
        app.wait(0.1);
        assert!(state(&app) != before, "{key:?}");
    }
    let mut app = song();
    let mute = mute(&mut app);
    walk_to(&mut app, mute);
    app.tap(Key::Space, Modifiers::NONE);
    assert!(app.studio.project.tracks[0].muted, "MUTE has Space");
}

/// Enter deletes what was asked about, and presses nothing behind it.
#[test]
fn enter_answers_the_question_and_presses_nothing_behind_it() {
    for from in ["MUTE", "the library", "a pad"] {
        let mut app = song();
        app.studio
            .project
            .tracks
            .push(Track::new(8, "B", TrackKind::Audio));
        app.studio.history = ProjectHistory::new(&app.studio.project);
        match from {
            "MUTE" => {
                let mute = mute(&mut app);
                walk_to(&mut app, mute);
            }
            "the library" => click_sound(&mut app),
            _ => app.click_pad(3),
        }
        let first = app.studio.project.tracks[0].clone();
        app.studio.track_delete = vec![8];
        app.wait(0.1);
        app.tap(Key::Enter, Modifiers::NONE);
        app.wait(0.1);
        assert!(app.studio.track_delete.is_empty(), "{from}: answered");
        assert_eq!(app.studio.project.tracks.len(), 1, "{from}: only B is gone");
        assert!(
            app.studio.project.tracks[0] == first,
            "{from}: T is untouched"
        );
    }
}

/// Escape closes the question, and the digit that came with it is not for the
/// Session behind it.
#[test]
fn escape_and_a_digit_in_one_slow_frame_launch_nothing() {
    let mut app = song();
    app.studio.view = View::Session;
    app.studio.track_delete = vec![TRACK];
    app.wait(0.1);
    let status = app.studio.status.clone();
    app.events(vec![
        key_event(Key::Escape, true, false, Modifiers::NONE),
        key_event(Key::Num1, true, false, Modifiers::NONE),
    ]);
    assert!(app.studio.track_delete.is_empty());
    assert!(app.studio.session_active.is_empty());
    assert!(!app.studio.playing);
    assert_eq!(app.studio.status, status);
}

/// He walked to MUTE with Tab and then clicked it: now Space plays.
#[test]
fn a_mouse_click_ends_the_walk_with_tab() {
    let mut app = song();
    let widget = mute(&mut app);
    walk_to(&mut app, widget);
    let on_it = app.text("M").center();
    app.click(on_it);
    app.wait(0.5);
    let muted = app.studio.project.tracks[0].muted;
    app.studio.playing = true;
    app.tap(Key::Space, Modifiers::NONE);
    assert!(!app.studio.playing);
    assert_eq!(app.studio.project.tracks[0].muted, muted);
}

/// Space on a grip that was reached with Tab is egui's click. It does not count
/// as one of the mouse, so the next Space is not for the song either.
#[test]
fn a_press_with_the_keyboard_is_no_click() {
    let mut app = song();
    app.focus_grip();
    let grip = focused_widget(&app).unwrap();
    app.ctx.memory_mut(|memory| memory.surrender_focus(grip));
    app.events(vec![]);
    walk_to(&mut app, grip);
    app.studio.playing = true;
    for _ in 0..2 {
        app.tap(Key::Space, Modifiers::NONE);
        app.wait(0.1);
        assert!(app.studio.playing);
    }
}

/// The marker he reached with the dot is lit, and Delete means it.
#[test]
fn the_marker_keys_work_after_a_click_in_the_library() {
    let mut app = song();
    let at = MusicalTime::from_ticks(10 * PPQ);
    app.studio.playhead_frame = app.studio.tick_to_frame(at.ticks());
    app.studio.add_marker_at_playhead();
    app.studio.playhead_frame = 0;
    app.wait(0.5);
    click_sound(&mut app);
    app.tap(Key::Period, Modifiers::NONE);
    app.wait(0.1);
    assert!(MarkerUiState::load(&app.ctx).focused_marker().is_some());
    app.tap(Key::Delete, Modifiers::NONE);
    assert!(app.studio.project.markers.is_empty(), "the lit marker");
    assert!(clip_start(&app).is_some(), "and not the clip");

    click_sound(&mut app);
    let shown = MarkerUiState::load(&app.ctx).show;
    app.tap(Key::F6, Modifiers::NONE);
    assert_eq!(MarkerUiState::load(&app.ctx).show, !shown, "F6");
    app.tap(Key::F4, Modifiers::NONE);
    assert!(MarkerUiState::load(&app.ctx).list_open, "F4");
}

/// F4 and F6 do not edit, so the note editor has no claim to them.
#[test]
fn the_marker_list_opens_from_the_note_editor() {
    let mut app = song();
    app.studio.detail = Detail::Clip;
    app.studio.edit_focus = EditFocus::Clips;
    app.studio.piano_note_owned = true;
    app.wait(0.1);
    assert!(app.studio.midi_detail_has_keys(&app.ctx));
    app.tap(Key::F4, Modifiers::NONE);
    assert!(MarkerUiState::load(&app.ctx).list_open);
}

/// A menu that a key opened: its button keeps the keyboard, so that the arrows
/// lead into the menu. None of it reaches the song.
#[test]
fn the_arrows_walk_through_a_menu_that_a_key_opened() {
    let mut app = song();
    let file = button(&mut app, "FILE");
    walk_to(&mut app, file);
    let before = state(&app);
    app.tap(Key::Space, Modifiers::NONE);
    app.wait(0.1);
    assert!(egui::Popup::is_any_open(&app.ctx), "Space opens the menu");
    app.tap(Key::ArrowDown, Modifiers::NONE);
    app.wait(0.1);
    let row = focused_widget(&app);
    assert!(row.is_some() && row != Some(file), "a row has the keyboard");
    assert!(egui::Popup::is_any_open(&app.ctx));
    assert!(state(&app) == before);
}

/// A Gate clip plays while Enter is down, also when a window takes the keys.
#[test]
fn a_gate_clip_stops_when_the_key_is_let_go_behind_a_window() {
    let mut app = song();
    app.studio.view = View::Session;
    app.wait(0.1);
    app.press(Key::Enter, Modifiers::NONE, false);
    app.studio.session_gate = Some(TRACK);
    app.studio.session_active.insert(TRACK, 20);
    app.studio.settings.open = true;
    app.events(vec![]);
    assert_eq!(app.studio.session_gate, Some(TRACK), "still held");
    app.release(Key::Enter);
    assert_eq!(app.studio.session_gate, None);
    assert!(app.studio.session_active.is_empty());
}
