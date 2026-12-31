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
