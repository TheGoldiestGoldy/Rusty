// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn focused_context() -> egui::Context {
    let ctx = eg_test_context();
    let _ = ctx.run(
        egui::RawInput {
            focused: true,
            ..Default::default()
        },
        |_| {},
    );
    ctx
}

#[test]
fn default_layout_keeps_the_owner_keys() {
    let white = [0, 2, 4, 5, 7, 9, 11, 12];
    let black = [1, 3, 6, 8, 10];
    assert_eq!(
        white.map(|semitone| DEFAULT_COMPUTER_KEY_MAP[semitone]),
        [
            egui::Key::A,
            egui::Key::S,
            egui::Key::D,
            egui::Key::F,
            egui::Key::G,
            egui::Key::H,
            egui::Key::J,
            egui::Key::K,
        ]
    );
    assert_eq!(
        black.map(|semitone| DEFAULT_COMPUTER_KEY_MAP[semitone]),
        [
            egui::Key::W,
            egui::Key::E,
            egui::Key::T,
            egui::Key::Y,
            egui::Key::U,
        ]
    );
}

#[test]
fn prefs_round_trip_and_ignore_bad_lines() {
    let text = "enabled 1\noctave -2\nvelocity 90\nmap 0 Q\nmap 1 W\nmap 1 E\nmap 99 A\nnonsense\n";
    let prefs = ComputerKeyboardPrefs::parse(text);
    assert!(prefs.enabled);
    assert_eq!(prefs.octave, -2);
    assert_eq!(prefs.velocity, 90);
    assert_eq!(prefs.layout[0], egui::Key::Q);
    assert_eq!(
        prefs.layout[1],
        egui::Key::W,
        "the second map for one note is ignored"
    );
    assert_eq!(ComputerKeyboardPrefs::parse(&prefs.text()), prefs);
    // A missing or damaged file keeps the defaults.
    assert_eq!(
        ComputerKeyboardPrefs::parse(""),
        ComputerKeyboardPrefs::default()
    );
}

#[test]
fn assign_rejects_conflicts_and_reserved_keys_then_reset_restores() {
    let mut studio = Studio::with_sample_rate(48_000);
    assert_eq!(studio.computer_key_map, DEFAULT_COMPUTER_KEY_MAP);
    assert!(
        studio.computer_keyboard_assign(0, egui::Key::K).is_err(),
        "K already plays the top C"
    );
    assert!(
        studio.computer_keyboard_assign(0, egui::Key::Z).is_err(),
        "Z is octave down"
    );
    assert!(
        studio
            .computer_keyboard_assign(0, egui::Key::Space)
            .is_err(),
        "not a note key"
    );
    studio.computer_keyboard_assign(0, egui::Key::Q).unwrap();
    assert_eq!(studio.computer_key_map[0], egui::Key::Q);
    studio.computer_keyboard_reset_layout();
    assert_eq!(studio.computer_key_map, DEFAULT_COMPUTER_KEY_MAP);
}

#[test]
fn release_all_routes_note_offs_to_hardware_throw_and_midi_take_and_lifts_sustain() {
    let mut studio = Studio::with_sample_rate(48_000);
    let track_id = studio.selected_track.unwrap();
    let node_a = Studio::track_midi_node(track_id).unwrap();
    let node_b = node_a + 1;
    studio
        .computer_keyboard_held
        .insert(egui::Key::A, (60, 100, node_a));
    studio
        .computer_keyboard_held
        .insert(egui::Key::S, (62, 90, node_a));
    studio
        .computer_keyboard_held
        .insert(egui::Key::D, (64, 80, node_b));
    studio
        .midi_held
        .insert((Arc::from("Computer keyboard"), 0, 60), node_a);
    studio
        .midi_held
        .insert((Arc::from("Computer keyboard"), 0, 62), node_a);
    studio
        .midi_held
        .insert((Arc::from("Computer keyboard"), 0, 64), node_b);
    studio
        .midi_sustain_node
        .insert((Arc::from("Computer keyboard"), 0), node_a);
    for note in [60u8, 62, 64] {
        studio.midi_external_held.insert(
            (Arc::from("Computer keyboard"), 0, note),
            (
                format!("UX18 missing output {}-{note}", std::process::id()),
                0,
            ),
        );
    }
    let mut take = MidiTake::new(track_id, 0, 48_000, studio.project.tempo_map.clone());
    take.note_on(0, 60, 100, 0);
    take.note_on(0, 62, 90, 0);
    take.note_on(0, 64, 80, 0);
    studio.midi_take = Some(take);
    studio.computer_keyboard_release_all();
    assert!(studio.computer_keyboard_held.is_empty());
    assert!(
        studio.midi_held.is_empty(),
        "all routed held notes are released"
    );
    assert_eq!(
        studio.midi_external_held.len(),
        3,
        "failed hardware NoteOffs retain their original output obligations for retry"
    );
    assert_eq!(studio.midi_pending_output_panics.len(), 3);
    assert!(
        studio.midi_sustain_node.is_empty(),
        "sustain is lifted on the held node"
    );
    let take = studio.midi_take.as_ref().unwrap();
    assert!(
        take.held.is_empty(),
        "the MIDI take records NoteOff for every released computer note"
    );
    let mut pitches: Vec<u8> = take.notes.iter().map(|note| note.pitch).collect();
    pitches.sort_unstable();
    assert_eq!(pitches, [60, 62, 64]);
}

#[test]
fn a_track_change_releases_notes_held_on_the_old_node() {
    let ctx = focused_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.computer_keyboard = true;
    // The demo's selected MIDI track owns a live node; a held note on a
    // different node belongs to the old target and must be released.
    studio
        .computer_keyboard_held
        .insert(egui::Key::A, (60, 100, 999));
    studio.computer_keyboard_input(&ctx);
    assert!(studio.computer_keyboard_held.is_empty());
}

#[test]
fn text_focus_releases_and_does_not_start_notes() {
    let ctx = focused_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.computer_keyboard = true;
    studio
        .computer_keyboard_held
        .insert(egui::Key::A, (60, 100, 500001));
    let field = egui::Id::new("computer-keys-text");
    let mut text = String::new();
    // Two frames: the first hands focus to the field, the second is the
    // key event the computer keyboard must leave alone.
    let _ = ctx.run(
        egui::RawInput {
            focused: true,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.add(egui::TextEdit::singleline(&mut text).id(field))
                    .request_focus();
            });
        },
    );
    let mut input = egui::RawInput {
        focused: true,
        events: vec![egui::Event::Key {
            key: egui::Key::S,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    };
    input.modifiers = egui::Modifiers::NONE;
    let _ = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add(egui::TextEdit::singleline(&mut text).id(field));
        });
    });
    studio.computer_keyboard_input(&ctx);
    assert!(studio.computer_keyboard_held.is_empty());
}

#[test]
fn a_modifier_shortcut_is_not_a_performance() {
    let ctx = ctx_with_keys(
        vec![egui::Key::S],
        egui::Modifiers {
            command: true,
            ctrl: true,
            ..Default::default()
        },
    );
    let mut studio = Studio::with_sample_rate(48_000);
    studio.computer_keyboard = true;
    studio.computer_keyboard_input(&ctx);
    assert!(
        studio.computer_keyboard_held.is_empty(),
        "ctrl+s must not start a note"
    );
}

fn ctx_with_keys(keys: Vec<egui::Key>, modifiers: egui::Modifiers) -> egui::Context {
    let ctx = eg_test_context();
    let events = keys
        .into_iter()
        .map(|key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        })
        .collect();
    let _ = ctx.run(
        egui::RawInput {
            focused: true,
            modifiers,
            events,
            ..Default::default()
        },
        |_| {},
    );
    ctx
}

#[test]
fn owns_only_its_keys_and_only_while_enabled() {
    let mut studio = Studio::with_sample_rate(48_000);
    assert!(!studio.computer_keyboard_owns_key(egui::Key::S));
    studio.computer_keyboard = true;
    assert!(studio.computer_keyboard_owns_key(egui::Key::S));
    assert!(
        studio.computer_keyboard_owns_key(egui::Key::Z),
        "octave control"
    );
    assert!(
        !studio.computer_keyboard_owns_key(egui::Key::Q),
        "not mapped by default"
    );
}

#[test]
fn disabling_releases_the_held_notes() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.computer_keyboard = true;
    studio
        .computer_keyboard_held
        .insert(egui::Key::A, (60, 100, 500001));
    studio.set_computer_keyboard(false);
    assert!(!studio.computer_keyboard);
    assert!(studio.computer_keyboard_held.is_empty());
}

#[test]
fn settings_midi_controls_persist_and_reload() {
    let dir = std::env::temp_dir().join(format!("rusty-computer-keys-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.settings.config_dir = Some(dir.clone());
    studio.set_computer_keyboard(true);
    studio.computer_keyboard_shift_octave(1);
    studio.computer_keyboard_set_velocity(64);
    studio.computer_keyboard_assign(0, egui::Key::Q).unwrap();
    let saved = ComputerKeyboardPrefs::load(Some(&dir));
    assert!(saved.enabled);
    assert_eq!(saved.octave, 1);
    assert_eq!(saved.velocity, 64);
    assert_eq!(saved.layout[0], egui::Key::Q);
    // A restart reads the same file back.
    assert_eq!(ComputerKeyboardPrefs::load(Some(&dir)), saved);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn duplicate_live_addresses_share_a_stable_identity() {
    let entries = midi_port_entries([
        "UX18 virtual A:Keys 128:0".to_owned(),
        "UX18 virtual A:Keys 129:0".to_owned(),
        "UX18 virtual B:Keys 130:0".to_owned(),
    ]);
    assert_eq!(entries[0].stable, "UX18 virtual A:Keys");
    assert_eq!(
        entries[1].stable, "UX18 virtual A:Keys",
        "two devices named A"
    );
    assert_eq!(entries[2].stable, "UX18 virtual B:Keys");
    assert_eq!(entries[0].live, "UX18 virtual A:Keys 128:0");
    assert_eq!(entries[1].live, "UX18 virtual A:Keys 129:0");
    assert_ne!(
        entries[0].live, entries[1].live,
        "live connections stay distinct"
    );
    assert!(is_virtual_midi_loop("Midi Through:Midi Through Port-0"));
    assert!(!is_virtual_midi_loop("AIR 192 6:MIDI 1"));
}

#[test]
fn midi_settings_page_renders_at_compact_width() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.computer_keyboard = true;
    studio.open_settings(SettingsSection::Midi);
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(980.0, 700.0))),
            ..Default::default()
        },
        |ctx| studio.settings_window(ctx),
    );
    assert!(studio.settings.open);
    assert_eq!(studio.settings.section, SettingsSection::Midi);
}

#[test]
fn key_repeat_holds_one_note_and_focus_loss_releases_it() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.computer_keyboard = true;
    studio
        .computer_keyboard_held
        .insert(egui::Key::A, (60, 100, 500001));
    let ctx = eg_test_context();
    let _ = ctx.run(
        egui::RawInput {
            focused: true,
            ..Default::default()
        },
        |_| {},
    );
    let modifiers = egui::Modifiers::NONE;
    let _ = ctx.run(
        egui::RawInput {
            focused: true,
            modifiers,
            events: vec![egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: true,
                modifiers,
            }],
            ..Default::default()
        },
        |_| {},
    );
    studio.computer_keyboard_input(&ctx);
    assert_eq!(
        studio.computer_keyboard_held.get(&egui::Key::A),
        Some(&(60, 100, 500001))
    );
    assert_eq!(
        studio.computer_keyboard_held.len(),
        1,
        "a repeat never adds another note"
    );
    // Losing focus while a key is down releases it.
    let _ = ctx.run(
        egui::RawInput {
            focused: false,
            ..Default::default()
        },
        |_| {},
    );
    studio.computer_keyboard_input(&ctx);
    assert!(studio.computer_keyboard_held.is_empty());
}

#[test]
fn layout_remap_follows_another_layout_and_resets() {
    let mut studio = Studio::with_sample_rate(48_000);
    // A non-QWERTY layout (for example AZERTY): reassign the home row.
    studio.computer_keyboard_assign(0, egui::Key::Q).unwrap();
    assert!(studio.computer_keyboard_assign(2, egui::Key::Z).is_err());
    assert_eq!(studio.computer_key_map[0], egui::Key::Q);
    assert!(
        !studio.computer_keyboard_owns_key(egui::Key::Q),
        "disabled still owns nothing"
    );
    studio.computer_keyboard = true;
    assert!(
        studio.computer_keyboard_owns_key(egui::Key::Q),
        "S editor shortcut must not fire"
    );
    assert!(
        !studio.computer_keyboard_owns_key(egui::Key::A),
        "replaced key is free"
    );
    assert!(studio.computer_keyboard_owns_key(egui::Key::S));
    studio.computer_keyboard_reset_layout();
    assert_eq!(studio.computer_key_map, DEFAULT_COMPUTER_KEY_MAP);
    assert!(studio.computer_keyboard_owns_key(egui::Key::A));
}

#[test]
fn default_note_keys_are_letters_shared_by_us_and_portuguese_layouts() {
    for key in DEFAULT_COMPUTER_KEY_MAP {
        let name = key.name();
        assert_eq!(name.chars().count(), 1, "{name} is one logical letter");
        assert!(name.chars().all(|c| c.is_ascii_uppercase()), "{name}");
    }
    // All five black-key letters and the eight white-key letters are
    // ordinary letters on US and Portuguese ABNT2 layouts.
    assert_eq!(DEFAULT_COMPUTER_KEY_MAP[0].name(), "A");
    assert_eq!(DEFAULT_COMPUTER_KEY_MAP[12].name(), "K");
}

#[test]
fn a_performance_letter_does_not_split_the_selected_arrangement_clip() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    let clip_id = studio.project.tracks[0].clips[0].id;
    studio.selected_clip = Some(clip_id);
    studio.playhead_frame = 24_000; // one beat at 120 BPM / 48 kHz, inside the 4-bar clip
    let before = studio.project.clone();
    studio.computer_keyboard = true;
    let modifiers = egui::Modifiers::NONE;
    let _ = ctx.run(
        egui::RawInput {
            modifiers,
            // Down and up again: egui takes a second press without a release for
            // a held key that repeats, and S ignores those.
            events: [true, false]
                .map(|pressed| egui::Event::Key {
                    key: egui::Key::S,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                })
                .into(),
            ..Default::default()
        },
        |ctx| studio.editor_shortcuts(ctx),
    );
    assert_eq!(
        studio.project, before,
        "S plays D instead of splitting the arrangement clip"
    );
    // Turning the keys off gives the arrangement shortcut back.
    studio.computer_keyboard = false;
    let _ = ctx.run(
        egui::RawInput {
            modifiers,
            events: vec![egui::Event::Key {
                key: egui::Key::S,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        },
        |ctx| studio.editor_shortcuts(ctx),
    );
    assert_ne!(
        studio.project, before,
        "S splits when computer keys are off"
    );
}

#[test]
fn parsed_layout_deduplicates_keys() {
    let prefs = ComputerKeyboardPrefs::parse("map 0 Q\nmap 1 Q\nmap 2 S\nmap 3 Z\n");
    assert_eq!(prefs.layout[0], egui::Key::Q);
    assert_eq!(
        prefs.layout[1],
        egui::Key::W,
        "duplicate assignment rejected"
    );
    assert_eq!(prefs.layout[2], egui::Key::S);
    assert_eq!(
        prefs.layout[3],
        egui::Key::E,
        "reserved octave key rejected"
    );
}

#[test]
fn an_armed_midi_track_is_the_target_when_another_kind_of_track_is_selected() {
    let mut studio = Studio::with_sample_rate(48_000);
    let midi_id = studio
        .project
        .tracks
        .iter()
        .find(|track| track.kind == TrackKind::Midi)
        .unwrap()
        .id;
    let audio_id = studio.add_audio_track_named("Audio 1");
    studio.selected_track = Some(audio_id);
    assert_eq!(
        studio.midi_selected_track_id(),
        None,
        "an unarmed project has no target"
    );
    studio.project.track_mut(midi_id).unwrap().armed = true;
    assert_eq!(
        studio.midi_selected_track_id(),
        Some(midi_id),
        "armed MIDI track receives notes"
    );
    studio.selected_track = Some(midi_id);
    studio.project.track_mut(midi_id).unwrap().armed = false;
    assert_eq!(
        studio.midi_selected_track_id(),
        Some(midi_id),
        "selected MIDI track wins"
    );
}

#[test]
fn silence_reasons_distinguish_opt_out_from_missing_target() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio
        .midi_ports
        .insert("Keys".into(), MidiPortSetting::default());
    assert_eq!(
        studio.midi_silence_reason_with("Keys", false).as_deref(),
        Some("track off")
    );
    // A busy/failed port keeps its exact connection error visible.
    studio
        .midi_port_errors
        .insert("Keys 12:0".into(), "connect midi: resource busy".into());
    studio.midi_ports.insert(
        "Keys".into(),
        MidiPortSetting {
            track: true,
            ..Default::default()
        },
    );
    assert_eq!(
        studio
            .midi_silence_reason_with("Keys 12:0", false)
            .as_deref(),
        Some("not connected · connect midi: resource busy")
    );
    studio.midi_ports.insert(
        "Keys".into(),
        MidiPortSetting {
            remote: true,
            ..Default::default()
        },
    );
    assert!(
        studio
            .midi_silence_reason_with("Keys", false)
            .unwrap()
            .starts_with("remote only")
    );
    studio.midi_ports.insert(
        "Keys".into(),
        MidiPortSetting {
            track: true,
            ..Default::default()
        },
    );
    assert_eq!(
        studio.midi_silence_reason_with("Keys", false).as_deref(),
        Some("not connected")
    );
    studio.selected_track = None;
    assert_eq!(
        studio.midi_silence_reason_with("Keys", true).as_deref(),
        Some("no midi track selected")
    );
    studio
        .project
        .tracks
        .push(Track::new(99, "Empty Keys", TrackKind::Midi));
    studio.selected_track = Some(99);
    // A MIDI track with no assigned instrument plays the built-in sine.
    assert!(
        studio
            .midi_silence_reason_with("Keys", true)
            .unwrap()
            .contains("no audio stream yet")
    );
    let audio_id = studio.add_audio_track_named("Audio 1");
    studio.selected_track = Some(audio_id);
    assert_eq!(
        studio.midi_silence_reason_for_selection().as_deref(),
        Some("no midi track selected · select or arm a midi track to play notes")
    );
}
