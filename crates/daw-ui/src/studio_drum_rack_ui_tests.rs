// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn wait_for_samples(studio: &mut Studio) {
    for _ in 0..500 {
        studio.native_samples.poll();
        if !studio.native_samples.is_loading() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("samples did not load");
}

#[test]
fn every_hat_shares_one_choke_group() {
    for hat in ["Closed Hat", "Pedal Hat", "Open Hat"] {
        assert_eq!(default_choke_for_factory_voice(hat), Some(1));
    }
    assert_eq!(default_choke_for_factory_voice("Kick"), None);
}

#[test]
fn a_factory_kit_lands_on_its_general_midi_pads_with_choked_hats() {
    for kit in daw_engine::drum_synth::factory_kits() {
        let rack = drum_rack_from_kit(kit);
        assert_eq!(rack.pads.len(), DRUM_PADS);
        for (voice, note) in kit.voices {
            let pad = rack
                .pads
                .iter()
                .position(|pad| {
                    matches!(&pad.sample,
                    Some(SampleRef::Factory { voice: v, .. }) if v == voice)
                })
                .unwrap();
            if (36..52).contains(note) {
                assert_eq!(rack.pads[pad].note, *note, "{voice}");
            }
            assert_eq!(rack.pads[pad].choke, default_choke_for_factory_voice(voice));
        }
    }
}

#[test]
fn loading_a_drum_rack_builds_a_playable_graph_and_survives_a_missing_file() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.load_native_device(None, DRUM_RACK_BANK);
    let track_id = studio.selected_track.unwrap();
    assert_eq!(studio.detail, Detail::Channel);
    assert_eq!(studio.native_kind(track_id), Some(NativeKind::DrumRack));
    // A missing file on pad 16 must not fail the graph.
    studio.edit_drum_rack(track_id, true, |rack| {
        rack.pads[15].sample = Some(SampleRef::File {
            path: "/nope/missing.wav".into(),
        });
    });
    let ctx = egui::Context::default();
    studio.poll_native_samples(&ctx);
    wait_for_samples(&mut studio);
    let missing = SampleRef::File {
        path: "/nope/missing.wav".into(),
    };
    assert!(matches!(
        studio.native_samples.status(&missing),
        NativeSampleStatus::Failed(_)
    ));
    let graph = studio.compiled_graph_with_live(false);
    assert!(graph.is_ok(), "{:?}", graph.err());
    // Offline graph compilation must not create a handle in the live map.
    assert!(
        studio
            .instrument_handles
            .drum_rack(&studio.instrument_key(track_id).unwrap())
            .is_none()
    );
    let labels = studio.drum_pad_labels(track_id).unwrap();
    assert_eq!(labels.len(), DRUM_PADS);
    assert!(labels.contains_key(&36) && labels.contains_key(&51));
}

#[test]
fn export_renders_drum_pads_from_the_factory_kit() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.load_native_device(None, DRUM_RACK_BANK);
    let track_id = studio.selected_track.unwrap();
    let track = studio.project.track_mut(track_id).unwrap();
    track.solo = true;
    let ClipKind::Midi(midi) = &mut track.clips[0].kind else {
        panic!("midi clip")
    };
    midi.notes.push(MidiNote {
        expression: None,
        step: Default::default(),
        pitch: 36,
        velocity: 120,
        muted: false,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ / 4),
    });
    let graph = studio.compiled_graph_with_live(false).unwrap();
    let schedule = studio.compiled_arrangement_schedule();
    let file = std::env::temp_dir().join(format!("rusty-drum-export-{}.wav", std::process::id()));
    let peak = render_mix_to_wav(graph, &schedule, 24_000, &file, 48_000).unwrap();
    let _ = fs::remove_file(file);
    assert!(peak > 0.1, "kick should be audible, peak {peak}");
}

#[test]
fn pad_sample_edits_round_trip_and_undo_leaves_other_banks_intact() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.load_native_device(None, DRUM_RACK_BANK);
    let id = studio.selected_track.unwrap();
    studio.edit_drum_rack(id, true, |rack| {
        rack.pad_mut(DrumBank::D, 0).unwrap().sample = rack.pads[0].sample.clone();
    });
    let clip = &mut studio.project.track_mut(id).unwrap().clips[0];
    let ClipKind::Midi(midi) = &mut clip.kind else {
        panic!("MIDI clip")
    };
    midi.notes = vec![MidiNote {
        expression: None,
        step: Default::default(),
        pitch: DrumBank::D.note(0).unwrap(),
        velocity: 127,
        muted: false,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ / 4),
    }];
    let render = |studio: &mut Studio| {
        let schedule = studio.compiled_arrangement_schedule();
        let graph = studio.compiled_plugin_export_graph().unwrap();
        let mut pcm = Vec::new();
        stream_export(graph, &schedule, 0, 4_800, false, |block| {
            pcm.extend(block.iter().map(|sample| sample.to_bits()));
            Ok(())
        })
        .unwrap();
        pcm
    };
    let plain = render(&mut studio);
    assert!(plain.iter().any(|&bits| f32::from_bits(bits).abs() > 0.05));
    let saved_rack = |studio: &Studio| {
        studio
            .project
            .tracks
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .instrument
            .as_ref()
            .unwrap()
            .drum_rack
            .clone()
            .unwrap()
    };
    let before = saved_rack(&studio);
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection.clone(), false);
    let start = studio.history.undo_len();
    let region = daw_core::PadRegion {
        start_frame: 120,
        end_frame: 1_200,
        rate: 48_000,
    };
    let mut edited = before.pad(DrumBank::D, 0).unwrap().clone();
    edited.region = Some(region);
    edited.fade_in_ms = 4;
    edited.fade_out_ms = 8;
    edited.reversed = true;
    studio.set_drum_pad_sample_edits(id, DrumBank::D, 0, &edited);
    studio
        .history
        .observe(&mut studio.project, selection, false);
    assert_eq!(studio.history.undo_len(), start + 1);
    let edited_render = render(&mut studio);
    assert_ne!(edited_render, plain);
    assert!(
        edited_render
            .iter()
            .any(|&bits| f32::from_bits(bits).abs() > 0.05)
    );
    let saved = daw_core::migrate::project_to_json(&studio.project, false).unwrap();
    studio.project = daw_core::migrate::load_project_bytes(&saved)
        .unwrap()
        .project;
    let reopened = saved_rack(&studio);
    assert_eq!(reopened.pad(DrumBank::D, 0), Some(&edited));
    assert_eq!(reopened.pads, before.pads);
    assert_eq!(render(&mut studio), edited_render);
    studio.history_step(false);
    assert_eq!(saved_rack(&studio), before);
    assert_eq!(render(&mut studio), plain);
}

#[test]
fn undo_restores_a_pad_edit_in_the_live_handle() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.load_native_device(None, DRUM_RACK_BANK);
    let track_id = studio.selected_track.unwrap();
    let mixed = default_drum_rack().pads[0].gain;
    let _ = studio.compiled_graph_with_live(true);
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection.clone(), false);
    studio.edit_drum_rack(track_id, false, |rack| rack.pads[0].gain = 0.25);
    studio
        .history
        .observe(&mut studio.project, selection, false);
    let key = studio.instrument_key(track_id).unwrap();
    assert_eq!(
        studio
            .instrument_handles
            .drum_rack(&key)
            .unwrap()
            .params()
            .pads[0]
            .gain,
        0.25
    );
    studio.history_step(false);
    assert_eq!(
        studio
            .instrument_handles
            .drum_rack(&key)
            .unwrap()
            .params()
            .pads[0]
            .gain,
        mixed
    );
}

#[test]
fn routed_pad_solo_follows_source_or_destination_and_preserves_print_boundaries() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.load_native_device(None, DRUM_RACK_BANK);
    let source = studio.selected_track.unwrap();
    let other = source + 10;
    let bus = source + 20;
    let mut second = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == source)
        .unwrap()
        .clone();
    second.id = other;
    studio.project.tracks.push(second);
    studio
        .project
        .tracks
        .push(Track::new(bus, "snare bus", TrackKind::Group));
    for id in [source, other] {
        studio
            .project
            .track_mut(id)
            .unwrap()
            .instrument
            .as_mut()
            .unwrap()
            .drum_rack
            .as_mut()
            .unwrap()
            .set_output_track(DrumBank::A, 2, Some(bus));
    }
    let source_track = |project: &Project, id| {
        project
            .tracks
            .iter()
            .position(|track| track.id == id)
            .unwrap()
    };
    let source_index = source_track(&studio.project, source);
    let other_index = source_track(&studio.project, other);
    let bus_index = source_track(&studio.project, bus);
    assert!(
        make_track_print_project(&studio.project, source)
            .unwrap_err()
            .contains("drum pad output")
    );
    assert!(
        make_track_print_project(&studio.project, bus)
            .unwrap_err()
            .contains("drum pad output")
    );
    studio.project.toggle_track_solo(source, false);
    assert!(
        studio
            .project
            .track_audible(&studio.project.tracks[bus_index])
    );
    assert!(studio.project.drum_pad_output_audible(
        &studio.project.tracks[source_index],
        &studio.project.tracks[bus_index]
    ));
    assert!(!studio.project.drum_pad_output_audible(
        &studio.project.tracks[other_index],
        &studio.project.tracks[bus_index]
    ));
    studio.project.toggle_track_solo(bus, false);
    assert!(studio.project.drum_pad_output_audible(
        &studio.project.tracks[source_index],
        &studio.project.tracks[bus_index]
    ));
    studio.project.tracks[source_index].muted = true;
    assert!(!studio.project.drum_pad_output_audible(
        &studio.project.tracks[source_index],
        &studio.project.tracks[bus_index]
    ));
}

#[test]
fn knob_edits_reach_the_handle_without_a_rebuild() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.load_native_device(None, DRUM_RACK_BANK);
    let track_id = studio.selected_track.unwrap();
    let _ = studio.compiled_graph_with_live(true);
    studio.soundfont_rebuild_pending = false;
    studio.edit_drum_rack(track_id, false, |rack| rack.pads[2].tune_st = 5.0);
    assert!(!studio.soundfont_rebuild_pending);
    let handle = &studio
        .instrument_handles
        .drum_rack(&studio.instrument_key(track_id).unwrap())
        .unwrap();
    assert_eq!(handle.params().pads[2].tune_st, 5.0);
}

/// The lower-left 3x3 plays from both key maps, every other pad still
/// plays from the pointer, and a focused text field keeps its keys.
#[test]
fn audition_map_plays_pads_and_text_input_keeps_keys() {
    use egui::{Event, Key, Modifiers, PointerButton, RawInput};

    fn key_event(key: Key, pressed: bool) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    fn frame(
        ctx: &egui::Context,
        studio: &mut Studio,
        track: u64,
        text: &mut String,
        text_id: &mut egui::Id,
        events: Vec<Event>,
    ) {
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0))),
                modifiers: events
                    .iter()
                    .find_map(|event| match event {
                        Event::Key { modifiers, .. } => Some(*modifiers),
                        _ => None,
                    })
                    .unwrap_or_default(),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    studio.draw_drum_rack_device(ui, track);
                    let response =
                        ui.add(egui::TextEdit::singleline(text).id(egui::Id::new("audition-text")));
                    *text_id = response.id;
                });
            },
        );
    }

    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.load_native_device(None, DRUM_RACK_BANK);
    let track = studio.selected_track.unwrap();
    let mut text = String::new();
    let mut text_id = egui::Id::NULL;
    frame(&ctx, &mut studio, track, &mut text, &mut text_id, vec![]);
    let grid = studio.drum_ui.grid_id.expect("the pad grid is drawn");
    ctx.memory_mut(|memory| memory.request_focus(grid));
    let before = studio.drum_ui.selected_pad;
    frame(
        &ctx,
        &mut studio,
        track,
        &mut text,
        &mut text_id,
        vec![Event::Key {
            key: Key::S,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers {
                ctrl: true,
                command: true,
                ..Modifiers::NONE
            },
        }],
    );
    assert_eq!(studio.drum_ui.selected_pad, before);
    assert!(studio.drum_ui.keyboard_audition.is_none());
    frame(
        &ctx,
        &mut studio,
        track,
        &mut text,
        &mut text_id,
        vec![key_event(Key::S, false)],
    );
    // Both nine-key maps reach their pads, and a release ends the note.
    for (pad, _, number, _, letter) in AUDITION_MAP {
        for key in [number, letter] {
            frame(
                &ctx,
                &mut studio,
                track,
                &mut text,
                &mut text_id,
                vec![key_event(key, true)],
            );
            assert_eq!(studio.drum_ui.selected_pad, pad, "{key:?} plays pad {pad}");
            assert_eq!(studio.drum_ui.keyboard_audition, Some((key, pad)));
            frame(
                &ctx,
                &mut studio,
                track,
                &mut text,
                &mut text_id,
                vec![key_event(key, false)],
            );
            assert_eq!(studio.drum_ui.keyboard_audition, None, "{key:?} released");
            ctx.memory_mut(|memory| memory.request_focus(grid));
        }
    }
    // The seven remaining pads still answer the pointer.
    for pad in [3, 7, 11, 12, 13, 14, 15] {
        let pos = studio.drum_ui.pad_rects[pad].center();
        frame(
            &ctx,
            &mut studio,
            track,
            &mut text,
            &mut text_id,
            vec![Event::PointerMoved(pos)],
        );
        frame(
            &ctx,
            &mut studio,
            track,
            &mut text,
            &mut text_id,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(
            studio.drum_ui.selected_pad, pad,
            "pad {pad} plays from the pointer"
        );
        frame(
            &ctx,
            &mut studio,
            track,
            &mut text,
            &mut text_id,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
    }
    // Tab reaches a pad outside the 3x3 and Enter auditions it.
    ctx.memory_mut(|memory| memory.request_focus(grid));
    frame(&ctx, &mut studio, track, &mut text, &mut text_id, vec![]);
    for _ in 0..4 {
        frame(
            &ctx,
            &mut studio,
            track,
            &mut text,
            &mut text_id,
            vec![key_event(Key::Tab, true)],
        );
    }
    frame(
        &ctx,
        &mut studio,
        track,
        &mut text,
        &mut text_id,
        vec![key_event(Key::Enter, true)],
    );
    assert_eq!(
        studio.drum_ui.selected_pad, 3,
        "Enter plays the tab-focused pad"
    );
    frame(
        &ctx,
        &mut studio,
        track,
        &mut text,
        &mut text_id,
        vec![key_event(Key::Enter, false)],
    );
    // A focused text field owns its keys: S types, it does not audition.
    let selected = studio.drum_ui.selected_pad;
    ctx.memory_mut(|memory| memory.request_focus(text_id));
    frame(&ctx, &mut studio, track, &mut text, &mut text_id, vec![]);
    frame(
        &ctx,
        &mut studio,
        track,
        &mut text,
        &mut text_id,
        vec![key_event(Key::S, true), Event::Text("s".into())],
    );
    assert_eq!(text, "s", "the text field receives the key");
    assert_eq!(studio.drum_ui.keyboard_audition, None);
    assert_eq!(studio.drum_ui.selected_pad, selected);
}

#[test]
fn batched_and_split_pad_clicks_count_once_while_held_pointer_does_not() {
    use egui::{Event, PointerButton, Pos2, RawInput};
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.load_native_device(None, DRUM_RACK_BANK);
    let track = studio.selected_track.unwrap();
    let draw = |studio: &mut Studio, events: Vec<Event>| -> egui::FullOutput {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    studio.draw_drum_rack_device(ui, track);
                });
            },
        )
    };
    let button = |pos: Pos2, pressed: bool| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = draw(&mut studio, vec![]);
    let nav = |studio: &Studio| studio.library.pad_load.selection_nav;

    // Split-frame press then release: exactly one navigation.
    let pad3 = studio.drum_ui.pad_rects[3].center();
    let before = nav(&studio);
    let _ = draw(&mut studio, vec![Event::PointerMoved(pad3)]);
    let _ = draw(&mut studio, vec![button(pad3, true)]);
    assert_eq!(nav(&studio), before + 1, "split press counts once");
    let _ = draw(&mut studio, vec![button(pad3, false)]);
    assert_eq!(
        nav(&studio),
        before + 1,
        "split release does not double count"
    );
    assert_eq!(studio.drum_ui.selected_pad, 3);

    // One-frame batched press+release: clicked() is true while
    // is_pointer_button_down_on() is false; still counts once.
    let pad5 = studio.drum_ui.pad_rects[5].center();
    let before = nav(&studio);
    let _ = draw(
        &mut studio,
        vec![
            Event::PointerMoved(pad5),
            button(pad5, true),
            button(pad5, false),
        ],
    );
    assert_eq!(nav(&studio), before + 1, "batched click counts once");
    assert_eq!(studio.drum_ui.selected_pad, 5);

    // Holding a press across frames is one press, not repeated clicks.
    let before = nav(&studio);
    let _ = draw(&mut studio, vec![Event::PointerMoved(pad5)]);
    let _ = draw(&mut studio, vec![button(pad5, true)]);
    assert_eq!(nav(&studio), before + 1);
    let _ = draw(&mut studio, vec![]);
    let _ = draw(&mut studio, vec![]);
    assert_eq!(nav(&studio), before + 1, "held frames are not clicks");
    let _ = draw(&mut studio, vec![button(pad5, false)]);
    assert_eq!(
        nav(&studio),
        before + 1,
        "release does not recount held press"
    );
}

#[test]
fn explicit_pad_and_bank_selection_advances_navigation_only_on_user_intent() {
    use egui::{Event, Key, PointerButton, Pos2, RawInput};

    fn text_centers(output: &egui::FullOutput, label: &str) -> Vec<Pos2> {
        let mut found = Vec::new();
        let mut stack: Vec<&egui::epaint::Shape> =
            output.shapes.iter().map(|clipped| &clipped.shape).collect();
        while let Some(shape) = stack.pop() {
            match shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                    found.push(text.pos + text.galley.size() / 2.0);
                }
                egui::epaint::Shape::Vec(children) => stack.extend(children.iter()),
                _ => {}
            }
        }
        found
    }

    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.load_native_device(None, DRUM_RACK_BANK);
    let track = studio.selected_track.unwrap();
    let draw = |studio: &mut Studio, events: Vec<Event>| -> egui::FullOutput {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    studio.draw_drum_rack_device(ui, track);
                });
            },
        )
    };
    let button = |pos: Pos2, pressed: bool| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let click = |studio: &mut Studio, pos: Pos2| {
        let _ = draw(studio, vec![Event::PointerMoved(pos)]);
        let _ = draw(studio, vec![button(pos, true)]);
        let _ = draw(studio, vec![button(pos, false)]);
    };

    let _ = draw(&mut studio, vec![]);
    assert_eq!(studio.library.pad_load.selection_nav, 0);
    // Automatic track reset changes bank/pad without being user navigation.
    studio.drum_ui.track = None;
    studio.drum_ui.bank = DrumBank::D;
    studio.drum_ui.selected_pad = 9;
    let output = draw(&mut studio, vec![]);
    assert_eq!(studio.drum_ui.bank, DrumBank::A);
    assert_eq!(studio.drum_ui.selected_pad, 0);
    assert_eq!(
        studio.library.pad_load.selection_nav, 0,
        "automatic reset must not count as explicit navigation"
    );
    let _ = draw(&mut studio, vec![]);
    assert_eq!(studio.library.pad_load.selection_nav, 0);

    // Open the shared bank picker and choose bank D.
    let bank_button = text_centers(&output, "bank A")[0];
    click(&mut studio, bank_button);
    let popup = draw(&mut studio, vec![]);
    let d_items = text_centers(&popup, "bank D");
    assert!(!d_items.is_empty(), "bank picker popup is visible");
    let bank_d = *d_items.iter().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
    click(&mut studio, bank_d);
    assert_eq!(studio.drum_ui.bank, DrumBank::D);
    assert_eq!(studio.library.pad_load.selection_nav, 1);
    let output = draw(&mut studio, vec![]);
    assert_eq!(
        studio.library.pad_load.selection_nav, 1,
        "stable frames do not repeat bank navigation"
    );

    // Choose the already-current bank D: an explicit same-value click.
    let bank_button = text_centers(&output, "bank D")[0];
    click(&mut studio, bank_button);
    let popup = draw(&mut studio, vec![]);
    let d_items = text_centers(&popup, "bank D");
    let current_d = *d_items.iter().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
    click(&mut studio, current_d);
    assert_eq!(studio.drum_ui.bank, DrumBank::D);
    assert_eq!(studio.library.pad_load.selection_nav, 2);

    // Same-pad pointer press is one navigation; holding the pointer does
    // not emit repeated navigation and release does not double-count it.
    let pad0 = studio.drum_ui.pad_rects[0].center();
    let nav = studio.library.pad_load.selection_nav;
    let _ = draw(&mut studio, vec![Event::PointerMoved(pad0)]);
    let _ = draw(&mut studio, vec![button(pad0, true)]);
    assert_eq!(studio.drum_ui.selected_pad, 0);
    assert_eq!(studio.library.pad_load.selection_nav, nav + 1);
    let _ = draw(&mut studio, vec![]);
    let _ = draw(&mut studio, vec![]);
    assert_eq!(
        studio.library.pad_load.selection_nav,
        nav + 1,
        "holding a pad must not count as repeated user navigation"
    );
    let _ = draw(&mut studio, vec![button(pad0, false)]);
    assert_eq!(studio.library.pad_load.selection_nav, nav + 1);

    // Unpolled away/back: both explicit pad clicks advance navigation even
    // though no poll_factory observes the intermediate state.
    let pad5 = studio.drum_ui.pad_rects[5].center();
    let nav = studio.library.pad_load.selection_nav;
    click(&mut studio, pad5);
    assert_eq!(studio.drum_ui.selected_pad, 5);
    assert_eq!(studio.library.pad_load.selection_nav, nav + 1);
    click(&mut studio, pad0);
    assert_eq!(studio.drum_ui.selected_pad, 0);
    assert_eq!(studio.library.pad_load.selection_nav, nav + 2);

    // Explicit keyboard audition selection is navigation too; release is not.
    let grid = studio.drum_ui.grid_id.expect("pad grid id");
    ctx.memory_mut(|memory| memory.request_focus(grid));
    let _ = draw(&mut studio, vec![]);
    let nav = studio.library.pad_load.selection_nav;
    let key_event = |pressed| Event::Key {
        key: Key::A,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = draw(&mut studio, vec![key_event(true)]);
    assert_eq!(studio.drum_ui.selected_pad, 4);
    assert_eq!(studio.library.pad_load.selection_nav, nav + 1);
    let _ = draw(&mut studio, vec![key_event(false)]);
    assert_eq!(studio.library.pad_load.selection_nav, nav + 1);
}

/// A Library sample lands on the pad where the primary button lifted, on
/// the real grid: not on a pad reached later in the same frame, not on a
/// pad under a floating layer, and not for another button's release.
#[test]
fn library_sample_drop_lands_only_on_the_visible_release_pad() {
    use egui::{Event, PointerButton, RawInput};
    const FROM: usize = 5;
    const TO: usize = 6;
    let button = |pos: Pos2, button: PointerButton, pressed: bool| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let dropped = SampleRef::File {
        path: "/nope/dropped.wav".into(),
    };
    for (case, covered, expected) in [
        ("move", false, Some(FROM)),
        ("gone", false, Some(FROM)),
        ("move", true, None),
        ("secondary", false, None),
        ("secondary then primary", false, None),
    ] {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.load_native_device(None, DRUM_RACK_BANK);
        let track = studio.selected_track.unwrap();
        let draw = |studio: &mut Studio, cover: Option<Rect>, events: Vec<Event>| {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    if let Some(cover) = cover {
                        egui::Area::new(egui::Id::new("pad-drop-cover"))
                            .order(egui::Order::Foreground)
                            .fixed_pos(cover.min)
                            .show(ctx, |ui| {
                                ui.allocate_exact_size(cover.size(), Sense::hover());
                            });
                    }
                    egui::CentralPanel::default().show(ctx, |ui| {
                        studio.draw_drum_rack_device(ui, track);
                    });
                },
            )
        };
        let samples = |studio: &Studio| -> Vec<Option<SampleRef>> {
            studio
                .project
                .tracks
                .iter()
                .find(|candidate| candidate.id == track)
                .unwrap()
                .instrument
                .as_ref()
                .unwrap()
                .drum_rack
                .as_ref()
                .unwrap()
                .pads
                .iter()
                .map(|pad| pad.sample.clone())
                .collect()
        };
        let _ = draw(&mut studio, None, vec![]);
        let _ = draw(&mut studio, None, vec![]);
        let cover = covered.then(|| studio.drum_ui.pad_rects[FROM]);
        let start = Pos2::new(2.0, 2.0);
        let _ = draw(
            &mut studio,
            cover,
            vec![
                Event::PointerMoved(start),
                button(start, PointerButton::Primary, true),
            ],
        );
        egui::DragAndDrop::set_payload(&ctx, LibraryItem::Sample("/nope/dropped.wav".into()));

        let from = studio.drum_ui.pad_rects[FROM];
        let hover = draw(&mut studio, cover, vec![Event::PointerMoved(from.center())]);
        let outlined = hover.shapes.iter().any(|clipped| {
            matches!(&clipped.shape,
                egui::epaint::Shape::Rect(shape) if shape.rect == from.expand(1.0)
                    && shape.stroke == Stroke::new(2.0_f32, EG_EMBER))
        });
        assert_eq!(
            outlined, !covered,
            "hover outline: {case}, covered {covered}"
        );

        let before = samples(&studio);
        let selected_before = studio.drum_ui.selected_pad;
        let nav_before = studio.library.pad_load.selection_nav;
        let a = studio.drum_ui.pad_rects[FROM].center();
        let b = studio.drum_ui.pad_rects[TO].center();
        let events = match case {
            "move" => vec![
                button(a, PointerButton::Primary, false),
                Event::PointerMoved(b),
            ],
            "gone" => vec![button(a, PointerButton::Primary, false), Event::PointerGone],
            "secondary then primary" => vec![
                button(a, PointerButton::Secondary, true),
                button(a, PointerButton::Secondary, false),
                button(a, PointerButton::Primary, false),
            ],
            _ => vec![
                button(a, PointerButton::Secondary, true),
                button(a, PointerButton::Secondary, false),
            ],
        };
        let _ = draw(&mut studio, cover, events);
        let mut wanted = before;
        if let Some(pad) = expected {
            wanted[pad] = Some(dropped.clone());
        }
        assert_eq!(
            studio.drum_ui.selected_pad,
            expected.unwrap_or(selected_before),
            "{case}"
        );
        assert_eq!(samples(&studio), wanted, "{case}, covered {covered}");
        assert_eq!(
            studio.library.pad_load.selection_nav,
            nav_before + u64::from(expected.is_some()),
            "{case}"
        );
        if case == "secondary then primary" {
            let _ = draw(
                &mut studio,
                None,
                vec![
                    Event::PointerMoved(b),
                    button(b, PointerButton::Primary, true),
                    button(b, PointerButton::Primary, false),
                ],
            );
            assert_eq!(studio.drum_ui.selected_pad, TO);
            assert_eq!(studio.library.pad_load.selection_nav, nav_before + 1);
            assert_eq!(samples(&studio), wanted);
        }
    }
}

#[test]
fn pad_editor_sits_beside_wide_and_below_narrow() {
    use egui::RawInput;
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.load_native_device(None, DRUM_RACK_BANK);
    let track = studio.selected_track.unwrap();
    let draw = |studio: &mut Studio, width: f32| {
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    studio.draw_drum_rack_device(ui, track);
                });
            },
        );
    };
    draw(&mut studio, 1400.0);
    let pads_right = studio
        .drum_ui
        .pad_rects
        .iter()
        .map(|rect| rect.right())
        .fold(f32::MIN, f32::max);
    assert!(
        studio.drum_ui.editor_rect.left() >= pads_right,
        "editor is beside the pads"
    );
    draw(&mut studio, 520.0);
    let pads_bottom = studio
        .drum_ui
        .pad_rects
        .iter()
        .map(|rect| rect.bottom())
        .fold(f32::MIN, f32::max);
    assert!(
        studio.drum_ui.editor_rect.top() >= pads_bottom,
        "editor stacks below the pads"
    );
}

#[test]
fn drum_rack_project_round_trips_through_save_and_old_projects_still_load() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.load_native_device(None, DRUM_RACK_BANK);
    let track_id = studio.selected_track.unwrap();
    studio.edit_drum_rack(track_id, false, |rack| {
        rack.pads[0].gain = 0.5;
        rack.pads[1].sample = Some(SampleRef::File {
            path: "kick.wav".into(),
        });
    });
    let text = serde_json::to_string(&studio.project).unwrap();
    let reopened: Project = serde_json::from_str(&text).unwrap();
    assert_eq!(reopened, studio.project);
    // An old project without the new fields still parses.
    let old = r#"{"bank":"GeneralUser.sf2","preset":"Rhodes"}"#;
    let instrument: BuiltinInstrument = serde_json::from_str(old).unwrap();
    assert!(instrument.drum_rack.is_none() && instrument.sampler.is_none());
}
