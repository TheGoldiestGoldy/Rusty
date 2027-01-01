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

/// Each leaves a widget with the keyboard, and the pointer over the timeline.
fn clicks() -> [(&'static str, fn(&mut App)); 3] {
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

/// X2 brought Delete for devices and pads. A clip that was selected before the
/// click on a sound is still what Delete removes.
#[test]
fn delete_removes_the_highlighted_thing_after_a_click_on_a_widget() {
    let mut app = song();
    click_sound(&mut app);
    app.tap(Key::Delete, Modifiers::NONE);
    assert_eq!(clip_start(&app), None, "the selected clip");
    app.undo();
    assert!(clip_start(&app).is_some());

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
