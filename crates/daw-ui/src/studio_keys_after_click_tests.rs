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
        assert!(focused_widget(&app).is_some(), "{what} has the keyboard");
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
        let owner = focused_widget(app);
        app.studio.playing = true;
        app.tap(Key::Space, Modifiers::NONE);
        assert!(!app.studio.playing, "{what}");
        assert!(!app.studio.factory.previewer.is_active(), "{what}");
        app.tap(Key::Space, Modifiers::NONE);
        assert!(app.studio.playing, "{what}: and again");
        assert_eq!(focused_widget(app), owner, "{what} keeps the keyboard");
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
        let owner = focused_widget(app);
        app.tap(Key::M, Modifiers::NONE);
        assert_eq!(app.studio.project.markers.len(), 1, "{what}: M");
        app.undo();
        assert!(app.studio.project.markers.is_empty(), "{what}: Ctrl+Z");
        app.tap(Key::L, Modifiers::NONE);
        assert!(app.studio.project.arrangement_loop.is_some(), "{what}: L");
        assert_eq!(focused_widget(app), owner, "{what} keeps the keyboard");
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

/// The library and a grip use the arrows, the pads do not. The keyboard stays
/// where it was, however often he presses.
#[test]
fn arrow_keys_stay_with_a_widget_that_uses_them() {
    for key in [
        Key::ArrowRight,
        Key::ArrowLeft,
        Key::ArrowDown,
        Key::ArrowUp,
    ] {
        after_each_click(|what, app| {
            let owner = focused_widget(app);
            let before = app.studio.project.tracks[0].clips.clone();
            for press in 1..=3 {
                app.tap(key, Modifiers::NONE);
                app.wait(0.1);
                assert_eq!(focused_widget(app), owner, "{what}, {key:?} {press}");
            }
            let moved = app.studio.project.tracks[0].clips != before;
            let sideways = matches!(key, Key::ArrowLeft | Key::ArrowRight);
            assert_eq!(moved, what == "a drum pad" && sideways, "{what}, {key:?}");
        });
    }
}

/// He walks through the list with the arrows: now Space plays what is lit. It
/// still stops a song that plays (D045).
#[test]
fn space_stays_with_the_library_once_he_uses_its_arrows() {
    let mut app = song();
    click_sound(&mut app);
    let lane = app.channel_volume() + Vec2::new(900.0, 0.0);
    app.events(vec![Event::PointerMoved(lane)]);
    for _ in 0..3 {
        app.tap(Key::ArrowDown, Modifiers::NONE);
    }
    let owner = |app: &App| app.studio.key_owner(&app.ctx, Key::Space, Modifiers::NONE);
    assert_eq!(owner(&app), KeyOwner::Widget, "the lit sound");
    app.studio.playing = true;
    app.tap(Key::Space, Modifiers::NONE);
    assert!(!app.studio.playing, "Space stops the song");
    assert_eq!(owner(&app), KeyOwner::Widget, "and then it is the list's");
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
    let owner = focused_widget(&app).expect("Tab reached a widget");
    assert!(!text_field_has_keyboard(&app.ctx));
    app.studio.playing = true;
    for _ in 0..2 {
        app.tap(Key::Space, Modifiers::NONE);
        assert!(app.studio.playing);
        assert_eq!(focused_widget(&app), Some(owner), "it keeps the keyboard");
    }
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
            app.another_window = Some("a new window")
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
    button_at(app, on_it)
}

fn button_at(app: &mut App, on_it: Pos2) -> egui::Id {
    app.events(vec![Event::PointerMoved(on_it)]);
    app.events(vec![]);
    let under = app
        .ctx
        .viewport(|view| view.interact_widgets.hovered.clone());
    let clickable = under.into_iter().find(|id| {
        let response = app.ctx.read_response(*id);
        response.is_some_and(|response| response.sense.senses_click())
    });
    clickable.unwrap_or_else(|| panic!("no button at {on_it:?}"))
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
    keyboard(enter, true)
}

/// The same without Tab and Escape, which take the keyboard from a widget by
/// themselves, and without Enter.
fn keyboard_that_leaves_the_focus() -> Vec<Event> {
    keyboard(false, false)
}

fn keyboard(enter: bool, tab_and_escape: bool) -> Vec<Event> {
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
            if !tab_and_escape && matches!(key, Key::Tab | Key::Escape) {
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
        // One question, one menu, Settings and a window: these leave the
        // keyboard where it is, so that the keys have to take it away.
        let kinds = [
            "remove channel",
            "file menu",
            "settings",
            "a window that no list names",
        ];
        let mut behind = vec![None, Some(mute(&mut app)), Some(library_keyboard_id())];
        app.click_pad(3);
        behind.push(focused_widget(&app));
        app.focus_grip();
        behind.push(focused_widget(&app));
        for (index, widget) in behind.into_iter().enumerate() {
            // Escape takes the keyboard from every widget, so first without it.
            for keys in [keyboard_that_leaves_the_focus(), whole_keyboard(enter)] {
                open(&mut app, front);
                if let Some(widget) = widget {
                    walk_to(&mut app, widget);
                    // Some take the keyboard for a field or a button of their own.
                    let there = focused_widget(&app) == Some(widget);
                    assert!(there || !kinds.contains(&what), "{what}, focus {index}");
                }
                let before = state(&app);
                let count = keys.len();
                app.events(keys);
                app.wait(1.0);
                assert!(state(&app) == before, "{what}, focus {index}, {count}");
            }
        }
        // One key after the other, each with MUTE behind the window.
        if !kinds.contains(&what) {
            continue;
        }
        let mute = mute(&mut app);
        for key in plain_keys() {
            open(&mut app, front);
            walk_to(&mut app, mute);
            let before = state(&app);
            // The first press takes the keyboard from MUTE. The second one
            // finds nothing there.
            for press in 1..=2 {
                app.tap(key, Modifiers::NONE);
                app.wait(0.1);
                assert!(state(&app) == before, "{what}, {key:?}, press {press}");
            }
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

/// What takes a click in the open menus, but for their ground and a scroll
/// bar: the rows.
fn rows_of_the_menus(app: &App) -> Vec<egui::WidgetRect> {
    app.ctx.viewport(|view| {
        let menus = view.prev_pass.widgets.layers();
        menus
            .filter(|(layer, _)| layer.order == egui::Order::Foreground)
            .flat_map(|(layer, rects)| {
                let ground = layer.id.with("move");
                rects.iter().filter(move |rect| rect.id != ground)
            })
            .filter(|rect| rect.enabled && rect.sense.senses_click() && !rect.sense.senses_drag())
            .copied()
            .collect()
    })
}

/// Each row of each menu, down to the last one and up again. The keyboard stays
/// in the menu, also where no further row is.
#[test]
fn the_arrows_reach_every_row_of_a_menu() {
    let kits = daw_engine::drum_synth::factory_kits().len();
    // With the least number of rows.
    let menus = [
        ("FILE", 3),
        ("EDIT", 3),
        ("VIEW", 3),
        ("PLUGINS", 3),
        ("+ AUTOMATION", 3),
        ("instrument automation", 1),
        ("rack output", 1),
        // This list scrolls.
        ("Boom Kit", kits),
        // Two lines of buttons. Down reaches one of each line.
        ("presets", 2),
    ];
    for (name, least) in menus {
        let mut app = song();
        let mut legends = app.texts();
        legends.retain(|(text, _)| text == name);
        // The library has "presets" too. The one of the device comes last.
        let at = if name == "presets" {
            legends.len() - 1
        } else {
            0
        };
        let opener = button_at(&mut app, legends[at].1.center());
        walk_to(&mut app, opener);
        let before = state(&app);
        app.tap(Key::Space, Modifiers::NONE);
        app.wait(0.1);
        assert!(egui::Popup::is_any_open(&app.ctx), "{name} is open");
        let row = |app: &App| {
            let widget = focused_widget(app).unwrap_or_else(|| panic!("{name}: a row"));
            let place = app
                .ctx
                .viewport(|view| view.prev_pass.widgets.get(widget).copied());
            let place = place.unwrap();
            assert_eq!(place.interact_rect, place.rect, "{name}: in view");
            assert_eq!(place.layer_id.order, egui::Order::Foreground, "{name}");
            let rows = rows_of_the_menus(app);
            assert!(rows.iter().any(|row| row.id == widget), "{name}: a row");
            let around = |other: &egui::WidgetRect| {
                other.id != widget && place.rect.contains_rect(other.rect)
            };
            assert!(!rows.iter().any(around), "{name}: not the ground of rows");
            widget
        };
        let press = |app: &mut App, key| {
            app.tap(key, Modifiers::NONE);
            app.wait(1.0);
            row(app)
        };
        let mut down = vec![press(&mut app, Key::ArrowDown)];
        loop {
            let next = press(&mut app, Key::ArrowDown);
            if down.last() == Some(&next) {
                break;
            }
            assert!(!down.contains(&next), "{name}: a row twice");
            down.push(next);
        }
        // The rows of this menu, without those of a menu that opens beside it.
        let rows = rows_of_the_menus(&app);
        let menu = rows.iter().find(|row| row.id == down[0]).unwrap().layer_id;
        let rows = rows.iter().filter(|row| row.layer_id == menu).count();
        assert!(rows >= least, "{name}: {rows} rows");
        if name == "presets" {
            assert!(down.len() >= least, "{name}: {} rows", down.len());
        } else {
            assert_eq!(down.len(), rows, "{name}: every row");
        }
        for _ in 0..2 {
            let stays = press(&mut app, Key::ArrowDown);
            assert_eq!(Some(&stays), down.last(), "{name}: below the last row");
        }
        for wanted in down.iter().rev().skip(1) {
            assert_eq!(press(&mut app, Key::ArrowUp), *wanted, "{name}: up again");
        }
        for _ in 0..2 {
            let stays = press(&mut app, Key::ArrowUp);
            assert_eq!(stays, down[0], "{name}: above the first row");
        }
        let mut last = down[0];
        for key in [Key::ArrowRight, Key::ArrowRight, Key::ArrowLeft] {
            let now = press(&mut app, key);
            assert!(name != "presets" || now != last, "{name}: {key:?}");
            last = now;
        }
        assert!(egui::Popup::is_any_open(&app.ctx), "{name} is still open");
        assert!(state(&app) == before, "{name}");
    }
}

/// Two quick presses that come in one slow frame.
fn twice(key: Key) -> Vec<Event> {
    let event = |pressed| key_event(key, pressed, false, Modifiers::NONE);
    vec![event(true), event(false), event(true), event(false)]
}

/// Arrows that come in neighbouring frames, as a held key sends them, and two in
/// one slow frame. The keyboard stays in the menu and every row is reached.
#[test]
fn a_held_arrow_stays_in_the_menu() {
    for name in ["FILE", "PLUGINS", "Boom Kit"] {
        let mut app = song();
        let opener = button(&mut app, name);
        walk_to(&mut app, opener);
        let before = state(&app);
        app.tap(Key::Space, Modifiers::NONE);
        app.wait(0.1);
        let hold = |app: &mut App, key, frames: usize| {
            let mut reached = Vec::new();
            for frame in 0..frames {
                app.press(key, Modifiers::NONE, frame > 0);
                let widget = focused_widget(app).unwrap_or_else(|| panic!("{name}: a row"));
                let rows = rows_of_the_menus(app);
                let there = rows.iter().any(|row| row.id == widget);
                assert!(there, "{name}: {key:?}, frame {frame}, left the menu");
                if reached.last() != Some(&widget) {
                    reached.push(widget);
                }
            }
            app.release(key);
            reached
        };
        let rows = rows_of_the_menus(&app).len();
        let down = hold(&mut app, Key::ArrowDown, rows + 20);
        assert_eq!(down.len(), rows, "{name}: every row");
        app.wait(0.5);
        let last = down.last().copied();
        assert_eq!(focused_widget(&app), last, "{name}: the last row");
        let place = app
            .ctx
            .viewport(|view| view.prev_pass.widgets.get(last.unwrap()).copied())
            .unwrap();
        assert_eq!(place.interact_rect, place.rect, "{name}: in view");
        let mut up = hold(&mut app, Key::ArrowUp, rows + 20);
        // The last row was lit before the first press.
        up.insert(0, last.unwrap());
        up.reverse();
        assert_eq!(up, down, "{name}: back to the first row");
        app.events(twice(Key::ArrowDown));
        assert_eq!(focused_widget(&app), Some(down[2]), "{name}: two at once");
        app.events(twice(Key::ArrowUp));
        assert_eq!(focused_widget(&app), Some(down[0]), "{name}: two at once");
        assert!(state(&app) == before, "{name}");
    }
}

/// The same in the list of the library.
#[test]
fn a_held_arrow_stays_in_the_library_list() {
    let mut app = song();
    let sounds = (0..15).map(|index| PathBuf::from(format!("/nowhere/kick{index:02}.wav")));
    app.studio.sample_paths = std::iter::once(PathBuf::from(SOUND))
        .chain(sounds)
        .collect();
    app.wait(0.5);
    click_sound(&mut app);
    let before = clip_start(&app);
    let ids: Vec<_> = app
        .studio
        .library
        .visible
        .iter()
        .map(|row| row.0.clone())
        .collect();
    assert_eq!(ids.len(), 16);
    let lit = |app: &App| {
        let lit = app.studio.library_selected.clone();
        ids.iter()
            .position(|id| Some(id) == lit.as_ref())
            .expect("a lit row")
    };
    let list = Some(library_keyboard_id());
    let first = lit(&app);
    for (key, end) in [
        (Key::ArrowDown, 15),
        (Key::ArrowUp, 0),
        (Key::ArrowRight, 15),
    ] {
        let (start, way) = (lit(&app) as i64, if end == 0 { -1 } else { 1 });
        for frame in 0..25 {
            app.press(key, Modifiers::NONE, frame > 0);
            assert_eq!(focused_widget(&app), list, "{key:?}, frame {frame}");
            let wanted = (start + way * (frame + 1)).clamp(0, 15) as usize;
            assert_eq!(lit(&app), wanted, "{key:?}, frame {frame}, from {first}");
        }
        app.release(key);
    }
    app.events(twice(Key::ArrowUp));
    assert_eq!(lit(&app), 13, "two at once");
    assert_eq!(clip_start(&app), before);
}

/// The Devices window on one of its pages.
fn devices(page: &str) -> App {
    let mut app = App::new(TrackKind::Midi, |_| {});
    let studio = &mut app.studio;
    studio.selected_track = Some(TRACK);
    let built_in = BuiltinKind::ALL
        .into_iter()
        .find(|kind| format!("{kind:?}") == page);
    if let Some(kind) = built_in {
        studio.assign_native_device(kind, 0);
    }
    studio.show_devices = true;
    studio.device_tab = match page {
        "no instrument" => DeviceTab::Native,
        "LNF-1" => {
            let device = BuiltinInstrument::new(daw_core::LNF1_BANK, "default");
            studio.project.tracks[0].instrument = Some(device);
            DeviceTab::Lnf1
        }
        "SoundFont" => {
            let device = BuiltinInstrument::new("absent.sf2", "Grand Piano");
            studio.project.tracks[0].instrument = Some(device);
            DeviceTab::Instrument
        }
        "audio / midi" => DeviceTab::Hardware,
        _ => DeviceTab::Native,
    };
    app.wait(1.0);
    app.studio.history = ProjectHistory::new(&app.studio.project);
    app.wait(1.0);
    app
}

fn device_pages() -> Vec<String> {
    let built_in = BuiltinKind::ALL.iter().map(|kind| format!("{kind:?}"));
    let others = ["no instrument", "LNF-1", "SoundFont", "audio / midi"];
    built_in.chain(others.map(str::to_owned)).collect()
}

/// "play the keyboard below or press space", says Rusty when the window opens.
#[test]
fn the_keys_work_beside_every_page_of_the_devices_window() {
    for page in device_pages() {
        let mut app = devices(&page);
        app.studio.playing = true;
        app.tap(Key::Space, Modifiers::NONE);
        assert!(!app.studio.playing, "{page}: Space");
        if !matches!(page.as_str(), "audio / midi" | "LNF-1") {
            app.press(Key::A, Modifiers::NONE, false);
            assert_eq!(app.studio.keyboard_held.len(), 1, "{page}: a note");
            app.release(Key::A);
        }
        app.tap(Key::K, Modifiers::NONE);
        assert!(app.studio.computer_keyboard, "{page}: K");
        app.press(Key::A, Modifiers::NONE, false);
        assert_eq!(
            app.studio.computer_keyboard_held.len(),
            1,
            "{page}: K and a note"
        );
        app.release(Key::A);
        app.studio.computer_keyboard = false;
        app.studio.project.tracks[0].volume = 0.5;
        app.wait(0.5);
        app.undo();
        assert_eq!(app.studio.project.tracks[0].volume, 1.0, "{page}: Ctrl+Z");
    }
}

/// Behind Settings no control of the Devices window takes a key.
#[test]
fn settings_keep_the_keys_from_the_devices_window() {
    for page in device_pages() {
        let mut app = devices(&page);
        let controls: Vec<egui::Id> = app.ctx.viewport(|view| {
            let widgets = view.prev_pass.widgets.layers();
            widgets
                .filter(|(layer, _)| layer.order == egui::Order::Middle)
                .flat_map(|(_, rects)| rects.iter())
                .filter(|rect| rect.enabled && rect.sense.is_focusable())
                .map(|rect| rect.id)
                .collect()
        });
        assert!(controls.len() > 3, "{page}: {} controls", controls.len());
        app.studio.settings.open = true;
        app.wait(0.1);
        let shown = |app: &App| {
            let menu = egui::Popup::is_any_open(&app.ctx);
            (app.studio.device_tab, app.studio.show_devices, menu)
        };
        let before = (state(&app), shown(&app));
        for control in controls {
            walk_to(&mut app, control);
            if text_field_has_keyboard(&app.ctx) {
                continue;
            }
            for key in [Key::Space, Key::ArrowUp] {
                walk_to(&mut app, control);
                app.tap(key, Modifiers::NONE);
            }
            assert!((state(&app), shown(&app)) == before, "{page}: {control:?}");
        }
    }
}

/// He can play while a song is exported. One window only shows how far it is,
/// and the other one opens by itself when it is done.
#[test]
fn the_keys_work_beside_the_windows_of_an_export() {
    let windows: [Front; 2] = [
        ("exporting", |app| app.another_window = Some("exporting")),
        ("export complete", |app| {
            app.studio.export_summary = Some(Vec::new());
        }),
    ];
    for (what, show) in windows {
        let mut app = song();
        app.studio.backend = Backend::Alsa;
        show(&mut app);
        app.wait(0.1);
        app.text(&what.to_uppercase());
        assert!(!app.studio.something_in_front(&app.ctx), "{what}");
        app.tap(Key::Space, Modifiers::NONE);
        assert!(app.studio.playing, "{what}: {}", app.studio.status);
        app.tap(Key::Space, Modifiers::NONE);
        assert!(!app.studio.playing, "{what}");
        app.tap(Key::M, Modifiers::NONE);
        assert_eq!(app.studio.project.markers.len(), 1, "{what}");
    }
}

const IGNORED: &str = "play ignored: close the open menu or window first";

/// Space stops the song whatever is in front, and starts it behind nothing.
/// Only a text field keeps it.
#[test]
fn space_stops_the_song_behind_anything_open_and_never_starts_it() {
    let without_a_field = ["remove channel", "delete clip", "settings", "file menu"];
    for front in fronts_with_an_answer().into_iter().chain(fronts()) {
        let what = front.0;
        let mut app = song();
        let mute = mute(&mut app);
        open(&mut app, front);
        let typing = text_field_has_keyboard(&app.ctx);
        assert!(!typing || !without_a_field.contains(&what), "{what}");
        if !typing {
            // Behind the window, so it is not what keeps Space.
            walk_to(&mut app, mute);
        }
        let before = app.studio.project.clone();
        app.studio.playing = true;
        app.studio.status.clear();
        app.press(Key::Space, Modifiers::NONE, false);
        assert_eq!(app.studio.playing, typing, "{what}: Space stops");
        if typing {
            continue;
        }
        // Held a little too long: he did not ask for a start.
        app.press(Key::Space, Modifiers::NONE, true);
        app.release(Key::Space);
        assert_ne!(app.studio.status, IGNORED, "{what}");
        assert!(app.studio.something_in_front(&app.ctx), "{what}: open");
        app.studio.backend = Backend::Alsa;
        app.tap(Key::Space, Modifiers::NONE);
        assert!(!app.studio.playing, "{what}: Space does not start");
        if what == "settings" {
            assert_eq!(app.studio.status, IGNORED);
        }
        assert!(app.studio.project == before, "{what}: nothing is pressed");
    }
}

/// A control that he reached with Tab keeps Space, also while the song plays.
#[test]
fn a_control_in_front_reached_with_tab_keeps_space() {
    let mut app = song();
    app.studio.settings.open = true;
    app.wait(0.1);
    let tab = button(&mut app, "GENERAL");
    walk_to(&mut app, tab);
    app.studio.playing = true;
    app.tap(Key::Space, Modifiers::NONE);
    assert!(app.studio.playing, "a tab of Settings");
    assert!(app.studio.settings.section == SettingsSection::General);

    let mut app = song();
    let file = button(&mut app, "FILE");
    walk_to(&mut app, file);
    app.studio.playing = true;
    for open in [true, false] {
        app.tap(Key::Space, Modifiers::NONE);
        app.wait(0.1);
        assert!(app.studio.playing, "FILE");
        assert_eq!(egui::Popup::is_any_open(&app.ctx), open);
    }
}

/// The ground of a menu or a window can have the keyboard, and nothing is lit
/// there. That is no control, so Space still stops the song.
#[test]
fn space_stops_the_song_from_the_ground_of_what_is_in_front() {
    let mut seen = Vec::new();
    for front in fronts_with_an_answer().into_iter().chain(fronts()) {
        let what = front.0;
        let mut app = song();
        open(&mut app, front);
        let grounds: Vec<egui::Id> = app.ctx.viewport(|view| {
            let layers = view.prev_pass.widgets.layers();
            layers
                .filter(|(layer, _)| layer.order != egui::Order::Background)
                .flat_map(|(layer, rects)| {
                    let ground = layer.id.with("move");
                    rects.iter().filter(move |rect| rect.id == ground)
                })
                .filter(|rect| rect.enabled && rect.sense.is_focusable())
                .map(|rect| rect.id)
                .collect()
        });
        for ground in grounds {
            walk_to(&mut app, ground);
            if what == "insert plug-in" {
                // Its search field takes the keyboard back in every frame.
                assert!(text_field_has_keyboard(&app.ctx), "{what}");
                continue;
            }
            assert_eq!(focused_widget(&app), Some(ground), "{what}");
            let before = app.studio.project.clone();
            app.studio.playing = true;
            app.tap(Key::Space, Modifiers::NONE);
            assert!(!app.studio.playing, "{what}: Space stops");
            assert!(app.studio.something_in_front(&app.ctx), "{what}: open");
            assert!(app.studio.project == before, "{what}: nothing is pressed");
            seen.push(what);
        }
    }
    assert!(seen.contains(&"file menu"), "{seen:?}");
}

/// Settings closed while a note of the key layout waits for its key.
fn settings_closed_with_a_note_armed() -> App {
    let mut app = song();
    app.studio.open_settings(SettingsSection::Midi);
    app.wait(0.1);
    app.studio.computer_key_remap = Some(0);
    app.wait(0.1);
    app.tap(Key::Comma, Modifiers::COMMAND);
    app.wait(0.1);
    assert!(!app.studio.settings.open);
    app
}

#[test]
fn a_note_that_waited_for_its_key_leaves_the_keyboard_to_the_song() {
    let mut app = settings_closed_with_a_note_armed();
    let layout = app.studio.computer_key_map;
    app.tap(Key::M, Modifiers::NONE);
    assert_eq!(app.studio.project.markers.len(), 1, "M");
    app.studio.playing = true;
    app.tap(Key::Space, Modifiers::NONE);
    assert!(!app.studio.playing, "Space stops");
    app.tap(Key::Space, Modifiers::NONE);
    assert!(app.studio.playing, "and starts");
    assert_eq!(app.studio.computer_key_map, layout);
}

/// The next key after Settings opens again is not taken for that note.
#[test]
fn a_note_that_waited_for_its_key_is_forgotten_when_settings_close() {
    let mut app = settings_closed_with_a_note_armed();
    let layout = app.studio.computer_key_map;
    app.studio.open_settings(SettingsSection::Midi);
    app.wait(0.1);
    app.tap(Key::Q, Modifiers::NONE);
    assert_eq!(app.studio.computer_key_map, layout);
    assert_eq!(app.studio.computer_key_remap, None);
}

/// What he types right after the window opens is the name, also its space: a
/// take that runs goes on. Enter confirms the name and Escape leaves it.
#[test]
fn a_window_that_asks_for_a_name_takes_the_typing_at_once() {
    type Name = fn(&App) -> Option<String>;
    let windows: [(Front, Name); 5] = [
        (
            ("rename channel", |app| {
                app.studio.track_rename = Some((TRACK, "old name".into()));
            }),
            |app| app.studio.track_rename.clone().map(|(_, name)| name),
        ),
        (
            ("rename marker", |app| {
                app.studio.project.markers = vec![daw_core::Marker {
                    id: 900,
                    name: "old name".into(),
                    at: MusicalTime::ZERO,
                    color: daw_core::TimelineColor::default(),
                }];
                let mut markers = MarkerUiState::load(&app.ctx);
                app.studio.begin_marker_rename(900, &mut markers);
                markers.save(&app.ctx);
            }),
            |app| app.studio.marker_rename.clone().map(|(_, name)| name),
        ),
        (
            ("save preset", |app| {
                app.studio.presets.dialog = Some(PresetSaveDialog {
                    target: PresetTarget::Effect {
                        track: TRACK,
                        uid: 11,
                    },
                    name: "old name".into(),
                });
            }),
            |app| app.studio.presets.dialog.clone().map(|ask| ask.name),
        ),
        (
            ("save master chain", |app| {
                app.studio.mastering.variation_name = Some("old name".into());
            }),
            |app| app.studio.mastering.variation_name.clone(),
        ),
        (
            ("save as template", |app| app.studio.open_template_save()),
            |app| app.studio.templates.dialog().map(|ask| ask.name),
        ),
    ];
    let root = std::env::temp_dir().join(format!("rusty-names-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for ((what, open), name) in windows {
        for last in [Key::Enter, Key::Escape] {
            let mut app = recording_into_a_slot(true);
            app.studio.playing = true;
            let store = daw_core::PresetStore::new(root.join("presets"));
            app.studio.presets.store = Some(store);
            app.studio.templates.set_root(root.join("templates"));
            let master = BuiltinEffect::new(BuiltinEffectKind::Eq3);
            app.studio.project.master.effects = vec![master];
            open(&mut app);
            app.events(vec![]);
            for letter in "my lead".chars() {
                let key = Key::from_name(&letter.to_string()).unwrap_or(Key::Space);
                let typed = Event::Text(letter.into());
                let press = key_event(key, true, false, Modifiers::NONE);
                app.events(vec![press, typed]);
                app.release(key);
            }
            assert_eq!(name(&app).as_deref(), Some("my lead"), "{what}");
            assert!(app.studio.playing, "{what}: the song plays on");
            assert!(app.studio.midi_take.is_some(), "{what}: the take runs");
            app.tap(last, Modifiers::NONE);
            app.wait(0.1);
            assert_eq!(name(&app), None, "{what}: {last:?} closes it");
            assert!(app.studio.midi_take.is_some(), "{what}: {last:?}");
            let confirmed = match what {
                "rename channel" => app.studio.project.tracks[0].name == "my lead",
                "rename marker" => app.studio.project.markers[0].name == "my lead",
                "save as template" => root.join("templates/my-lead").exists(),
                _ => app.studio.status.contains("saved"),
            };
            assert_eq!(confirmed, last == Key::Enter, "{what}: {last:?}");
            let _ = fs::remove_dir_all(&root);
        }
    }
}

/// The take is finished and kept, as with the button.
#[test]
fn space_stops_a_take_behind_settings() {
    let mut app = recording_into_a_slot(true);
    app.studio.playing = true;
    app.studio.settings.open = true;
    app.wait(0.1);
    app.tap(Key::Space, Modifiers::NONE);
    assert!(!app.studio.playing);
    assert!(app.studio.midi_take.is_none());
}

fn recording_into_a_slot(begun: bool) -> App {
    let mut app = song();
    app.studio.view = View::Session;
    app.studio.backend = Backend::Alsa;
    app.studio.start_monitor_driver();
    let scene = app.studio.project.session.as_ref().unwrap().scenes[0];
    let slot = SessionRecordTarget {
        track: TRACK,
        scene,
        overdub: None,
        bars: None,
    };
    let tempo = app.studio.project.tempo_map.clone();
    let mut take = MidiTake::new(TRACK, 0, app.studio.sample_rate, tempo);
    take.timing = Some(app.studio.session_record_plan(slot));
    app.studio.midi_take = Some(take);
    app.studio.session_record_target = Some(slot);
    app.studio.session_record_ticket = 1;
    let driver = app.studio.driver.as_ref().expect("a driver");
    let start = if begun { 1 } else { u64::MAX };
    let telemetry = driver.telemetry();
    // A take has begun once the engine has rendered its first frame.
    let limit = Instant::now() + Duration::from_secs(5);
    while begun && telemetry.rendered_frames.load(Ordering::Acquire) < start {
        assert!(Instant::now() < limit, "the engine renders nothing");
        std::thread::sleep(Duration::from_millis(1));
    }
    telemetry.recording_start.store(start, Ordering::Release);
    app.events(vec![]);
    assert_eq!(app.studio.waiting_for_record_start(), !begun);
    app
}

/// No key throws a recording away. Escape only calls off one that has not
/// begun, and only when it is not for something else.
#[test]
fn escape_never_ends_a_running_take() {
    let ways: [Front; 5] = [
        ("nothing", |_| {}),
        ("a menu", |app| open_menu(app, "VIEW")),
        ("a question", |app| app.studio.track_delete = vec![TRACK]),
        ("Settings", |app| app.studio.settings.open = true),
        ("the search field", |app| {
            app.tap(Key::F, Modifiers::COMMAND)
        }),
    ];
    for begun in [true, false] {
        for (what, open) in ways {
            let mut app = recording_into_a_slot(begun);
            open(&mut app);
            app.wait(0.1);
            assert!(app.studio.session_record_target.is_some());
            app.tap(Key::Escape, Modifiers::NONE);
            let called_off = app.studio.session_record_target.is_none();
            let free = what == "nothing" && !begun;
            assert_eq!(called_off, free, "{what}, begun: {begun}");
            assert_eq!(app.studio.midi_take.is_none(), free);
        }
    }
}

/// After a click on a pad the arrows move the clip, a step for each press.
#[test]
fn arrows_after_a_click_on_a_pad_are_one_step_each() {
    let mut app = song();
    app.click_pad(3);
    app.studio.edit_focus = EditFocus::Clips;
    let from = clip_start(&app).unwrap();
    for _ in 0..3 {
        app.tap(Key::ArrowRight, Modifiers::NONE);
        app.time += 0.1;
        app.events(vec![]);
    }
    let step = (clip_start(&app).unwrap() - from) / 3;
    assert!(step > 0);
    for left in [2, 1, 0] {
        app.undo();
        assert_eq!(clip_start(&app), Some(from + left * step));
    }
}

/// Ctrl+X takes the lit marker, as Delete does.
#[test]
fn ctrl_x_takes_the_lit_marker_and_not_the_clip() {
    for library in [false, true] {
        let mut app = song();
        app.studio.playhead_frame = app.studio.tick_to_frame(10 * PPQ);
        app.studio.add_marker_at_playhead();
        app.studio.playhead_frame = 0;
        app.wait(0.5);
        if library {
            click_sound(&mut app);
        }
        app.tap(Key::Period, Modifiers::NONE);
        app.wait(0.1);
        app.tap(Key::X, Modifiers::COMMAND);
        assert!(app.studio.project.markers.is_empty(), "library: {library}");
        assert!(clip_start(&app).is_some(), "library: {library}");
    }
}

/// Tab still walks behind a window, so that it can reach the window. The key
/// after it presses nothing there, also when both come in one slow frame.
#[test]
fn a_key_after_tab_presses_nothing_behind_a_window() {
    let fronts: [Front; 2] = [
        ("settings", |app| app.studio.settings.open = true),
        ("a window that no list names", |app| {
            app.another_window = Some("a new window");
        }),
    ];
    for front in fronts {
        for key in [Key::Space, Key::Enter, Key::ArrowRight] {
            for one_frame in [false, true] {
                let mut app = song();
                app.studio.view = View::Session;
                app.wait(0.1);
                open(&mut app, front);
                let before = state(&app);
                let tab = key_event(Key::Tab, true, false, Modifiers::NONE);
                let press = key_event(key, true, false, Modifiers::NONE);
                if one_frame {
                    app.events(vec![tab, press]);
                } else {
                    app.events(vec![tab]);
                    assert!(focused_widget(&app).is_some(), "Tab reached something");
                    app.events(vec![press]);
                }
                app.wait(0.1);
                let what = front.0;
                assert!(state(&app) == before, "{what}, {key:?}, {one_frame}");
            }
        }
    }
}

// ---- number boxes in a menu

/// A clip of one note on a track with no drums, or with them, shown below.
fn menu_editor(kind: Option<BuiltinInstrument>) -> App {
    let mut app = App::new(TrackKind::Midi, |track| {
        track.instrument = kind;
        track.clips.push(Clip {
            id: 20,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 36,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(240),
                velocity: 100,
                muted: false,
            }])),
            scale_override: None,
            groove: None,
            color: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
        });
    });
    app.studio.select_arrangement_clip(TRACK, 20, false, false);
    app.studio.detail = Detail::Clip;
    app.wait(0.5);
    app
}

fn right_click(app: &mut App, pos: Pos2) {
    app.events(vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        app.events(vec![Event::PointerButton {
            pos,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        }]);
    }
    app.wait(0.2);
}

/// A name, and how to open it.
type Menu = (&'static str, fn() -> App);

/// Each menu that holds a number box, open.
fn menus_with_numbers() -> [Menu; 5] {
    [
        ("lane tools", || {
            let mut app = menu_editor(None);
            app.width = 1100.0;
            app.wait(0.5);
            let tools = app.text("LANE TOOLS").center();
            app.click(tools);
            app.wait(0.2);
            app
        }),
        ("velocity", || {
            let mut app = menu_editor(None);
            let lane = app.text("DRAW").center();
            right_click(&mut app, lane + Vec2::new(200.0, 40.0));
            app
        }),
        ("step", || {
            let mut app = menu_editor(Some(BuiltinInstrument::drum_rack(default_drum_rack())));
            let cell = app.studio.step_ui.geometry.cell_center(0, 0);
            right_click(&mut app, cell);
            app
        }),
        ("tempo point", || {
            let mut app = menu_editor(None);
            let show = egui::Id::new("show_arrangement_tempo");
            app.ctx.data_mut(|data| data.insert_temp(show, true));
            app.wait(0.5);
            let point = egui::Id::new(("arrangement_tempo_point", 0_i64));
            let point = app.ctx.read_response(point).expect("a tempo point").rect;
            app.click(point.center());
            app.click(point.center());
            app.wait(0.2);
            app
        }),
        ("tempo", || {
            let mut app = menu_editor(None);
            let show = egui::Id::new("show_arrangement_tempo");
            app.ctx.data_mut(|data| data.insert_temp(show, true));
            app.wait(0.5);
            let lane = egui::Id::new("arrangement_tempo_lane");
            let lane = app.ctx.read_response(lane).expect("the tempo lane").rect;
            let zoom = app.studio.zoom;
            right_click(
                &mut app,
                Pos2::new(lane.left() + 4.5 * zoom, lane.bottom() - 10.0),
            );
            app
        }),
    ]
}

/// The rows of the open menu, and which of them are number boxes.
fn lines_of_the_menu(app: &App) -> Vec<(egui::WidgetRect, bool)> {
    let thin = app.ctx.style().spacing.scroll.bar_width + 2.0;
    let mut rows: Vec<_> = app.ctx.viewport(|view| {
        let menus = view.prev_pass.widgets.layers();
        menus
            .filter(|(layer, _)| layer.order == egui::Order::Foreground)
            .flat_map(|(layer, rects)| {
                let ground = layer.id.with("move");
                rects.iter().filter(move |rect| rect.id != ground)
            })
            .filter(|rect| rect.enabled && rect.sense.senses_click() && rect.sense.is_focusable())
            .filter(|rect| rect.rect.width().min(rect.rect.height()) > thin)
            .map(|rect| (*rect, rect.sense.senses_drag()))
            .collect()
    });
    rows.sort_by(|a, b| a.0.rect.center().y.total_cmp(&b.0.rect.center().y));
    rows
}

/// What the number boxes of the menu show.
fn numbers(app: &App) -> Vec<String> {
    let boxes = lines_of_the_menu(app);
    let boxes = boxes.iter().filter(|(_, number)| *number);
    let texts = app.texts();
    boxes
        .map(|(widget, _)| {
            let shown = texts
                .iter()
                .filter(|(_, at)| widget.rect.contains(at.center()));
            let digits = shown.flat_map(|(text, _)| text.chars());
            digits.filter(char::is_ascii_digit).collect()
        })
        .collect()
}

/// Tap `key` until the keyboard stays where it is, and say where it went.
fn walk(app: &mut App, key: Key, what: &str) -> Vec<egui::Id> {
    let mut way = vec![focused_widget(app).expect("a row")];
    for _ in 0..40 {
        app.tap(key, Modifiers::NONE);
        app.wait(0.3);
        let now = focused_widget(app).unwrap_or_else(|| panic!("{what}: a row"));
        if way.last() == Some(&now) {
            return way;
        }
        way.push(now);
    }
    panic!("{what}: no end");
}

#[test]
fn the_arrows_walk_past_number_boxes() {
    for (what, open) in menus_with_numbers() {
        let mut app = open();
        assert!(egui::Popup::is_any_open(&app.ctx), "{what} is open");
        let lines = lines_of_the_menu(&app);
        assert!(lines.iter().any(|line| line.1), "{what}: a number box");
        let height = |id: &egui::Id| {
            let line = lines.iter().find(|line| line.0.id == *id);
            line.unwrap_or_else(|| panic!("{what}: left the menu"))
                .0
                .rect
                .center()
                .y
        };
        walk_to(&mut app, lines[0].0.id);
        let down = walk(&mut app, Key::ArrowDown, what);
        let last = lines.last().unwrap().0.rect.center().y;
        assert_eq!(
            height(down.last().unwrap()),
            last,
            "{what}: to the last line"
        );
        let up = walk(&mut app, Key::ArrowUp, what);
        let first = lines[0].0.rect.center().y;
        assert_eq!(
            height(up.last().unwrap()),
            first,
            "{what}: to the first line"
        );
    }
}

#[test]
fn an_arrow_never_changes_a_number_in_a_menu() {
    for (what, open) in menus_with_numbers() {
        let mut app = open();
        let (shown, before) = (numbers(&app), app.studio.project.clone());
        let lines = lines_of_the_menu(&app);
        for &(widget, _) in lines.iter().filter(|line| line.1) {
            for key in [Key::ArrowUp, Key::ArrowDown] {
                walk_to(&mut app, widget.id);
                app.wait(0.3);
                app.tap(key, Modifiers::NONE);
                app.wait(0.3);
                assert_eq!(numbers(&app), shown, "{what}: {key:?}");
                assert!(app.studio.project == before, "{what}: {key:?}");
            }
        }
    }
}

#[test]
fn a_number_typed_in_a_menu_counts_when_the_arrow_leads_on() {
    for with_enter in [false, true] {
        let mut app = menus_with_numbers()[1].1();
        let lines = lines_of_the_menu(&app);
        let at = lines.iter().position(|line| line.1).unwrap();
        let set = lines[at].0.id;
        // He comes to the box from the key beside it, as with the arrows.
        let beside = lines.iter().find(|line| {
            !line.1 && (line.0.rect.center().y - lines[at].0.rect.center().y).abs() < 1.0
        });
        walk_to(&mut app, beside.expect("SET").0.id);
        app.tap(Key::ArrowLeft, Modifiers::NONE);
        app.wait(0.3);
        assert_eq!(focused_widget(&app), Some(set), "{with_enter}");
        app.type_text("73");
        if with_enter {
            app.tap(Key::Enter, Modifiers::NONE);
            app.wait(0.3);
        }
        app.tap(Key::ArrowDown, Modifiers::NONE);
        app.wait(0.3);
        assert_eq!(numbers(&app)[0], "73", "{with_enter}");
        assert!(egui::Popup::is_any_open(&app.ctx), "{with_enter}");
        let now = focused_widget(&app).expect("the walk goes on");
        assert_ne!(now, set, "{with_enter}");
        assert!(lines.iter().any(|line| line.0.id == now), "{with_enter}");
    }
}

// ---- name windows

#[test]
fn a_master_chain_of_a_used_name_is_not_overwritten() {
    let root = std::env::temp_dir().join(format!("rusty-chains-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let mut app = song();
    app.studio.presets.store = Some(daw_core::PresetStore::new(root.clone()));
    app.studio.project.master.effects = vec![BuiltinEffect::new(BuiltinEffectKind::Eq3)];
    let save = |app: &mut App| {
        app.studio.mastering.variation_name = Some("my chain".into());
        app.wait(0.2);
        app.tap(Key::Enter, Modifiers::NONE);
        app.wait(0.2);
    };
    save(&mut app);
    let files = || {
        let mut found = Vec::new();
        let mut folders = vec![root.clone()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    found.push((path.clone(), fs::read(path).unwrap()));
                }
            }
        }
        found
    };
    let first = files();
    assert_eq!(first.len(), 1);
    app.studio.project.master.effects = vec![BuiltinEffect::new(BuiltinEffectKind::Compressor)];
    save(&mut app);
    assert_eq!(files(), first, "the older chain is as it was");
    let asked = app.studio.mastering.variation_name.as_deref();
    assert_eq!(asked, Some("my chain"), "the window stays");
    let error = app.studio.error.as_deref().unwrap_or_default();
    assert!(error.contains("already exists"), "{error}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn save_chain_suggests_a_name_that_no_chain_has() {
    let root = std::env::temp_dir().join(format!("rusty-chain-names-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let mut app = song();
    app.studio.presets.store = Some(daw_core::PresetStore::new(root.clone()));
    app.studio.project.master.effects = vec![BuiltinEffect::new(BuiltinEffectKind::Eq3)];
    for wanted in ["master chain", "master chain 2", "master chain 3"] {
        let suggested = app.studio.suggested_chain_name();
        assert_eq!(suggested, wanted);
        app.studio.mastering.variation_name = Some(suggested);
        app.wait(0.2);
        app.tap(Key::Enter, Modifiers::NONE);
        app.wait(0.2);
        let open = app.studio.mastering.variation_name.as_deref();
        assert_eq!(open, None, "{wanted} is saved");
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn two_name_windows_never_share_a_field() {
    let mut app = song();
    app.studio.track_rename = Some((TRACK, "old".into()));
    app.wait(0.2);
    app.type_text("Bass");
    app.tap(Key::Enter, Modifiers::NONE);
    app.wait(0.2);
    assert_eq!(app.studio.project.tracks[0].name, "Bass");

    app.studio.track_rename = Some((TRACK, "Bass".into()));
    app.wait(0.2);
    app.studio.open_template_save();
    app.wait(0.2);
    let template = |app: &App| app.studio.templates.dialog().map(|ask| ask.name);
    let channel = |app: &App| app.studio.track_rename.clone().map(|(_, name)| name);
    app.type_text("Drums");
    assert_eq!(template(&app).as_deref(), Some("Drums"));
    assert_eq!(
        channel(&app).as_deref(),
        Some("Bass"),
        "only one field types"
    );
    // The field of the template window knows nothing of the channel's.
    for _ in 0..8 {
        app.undo();
    }
    let back = template(&app).unwrap();
    assert!(!back.contains("Bass") && back != "old", "{back:?}");
    app.studio.templates.close_dialog();
    app.wait(0.2);
    assert_eq!(channel(&app).as_deref(), Some("Bass"));
}

/// Window edges, scroll areas and the ground show no light, so Tab does not
/// stay on them, whichever way it walks.
#[test]
fn tab_stops_only_on_controls_in_what_is_in_front() {
    for front in fronts_with_an_answer().into_iter().chain(fronts()) {
        let what = front.0;
        for with in [Modifiers::NONE, Modifiers::SHIFT] {
            let mut app = song();
            open(&mut app, front);
            let thin = app.ctx.style().spacing.scroll.bar_width + 2.0;
            for press in 0..30 {
                app.tap(Key::Tab, with);
                // egui goes one widget a frame; the app asks for these itself.
                for _ in 0..8 {
                    app.wait(0.1);
                }
                let Some(widget) = focused_widget(&app) else {
                    continue;
                };
                let place = app
                    .ctx
                    .viewport(|view| view.prev_pass.widgets.get(widget).copied());
                let Some(place) = place else { continue };
                if place.layer_id.order == egui::Order::Background {
                    continue;
                }
                let lit = place.sense.senses_click()
                    && widget != place.layer_id.id.with("move")
                    && !(place.sense.senses_drag()
                        && place.rect.width().min(place.rect.height()) <= thin);
                assert!(lit, "{what}, {with:?}, press {press}: {place:?}");
            }
        }
    }
}
