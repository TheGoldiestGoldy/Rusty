// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use egui::{Event, PointerButton, RawInput};

/// A studio with a DRUM RACK track holding one empty two-bar clip,
/// selected and shown in the bottom editor.
fn drum_studio() -> (Studio, egui::Context, u64, u64) {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    // These tests are about steps, so every pad has a row.
    studio.step_ui.lanes.count = StepDrumCount::ALL_PADS;
    studio.load_native_device(None, DRUM_RACK_BANK);
    let track_id = studio.selected_track.unwrap();
    let clip_id = 77_001;
    let track = studio.project.track_mut(track_id).unwrap();
    track.clips.push(Clip {
        id: clip_id,
        start: MusicalTime::from_ticks(0),
        duration: MusicalTime::from_ticks(8 * PPQ),
        kind: ClipKind::Midi(MidiClip::default()),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    studio.select_arrangement_clip(track_id, clip_id, false, false);
    studio
        .history
        .observe(&mut studio.project, EditorSelection::default(), false);
    (studio, ctx, track_id, clip_id)
}

fn frame(ctx: &egui::Context, studio: &mut Studio, events: Vec<Event>, modifiers: egui::Modifiers) {
    let _ = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 600.0))),
            events,
            modifiers,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let (track_id, clip) = studio
                    .selected_clip_pair()
                    .map(|(track, clip)| (track.id, clip.clone()))
                    .unwrap();
                studio.step_editor(ui, track_id, &clip);
            });
        },
    );
}

fn button(pos: Pos2, pressed: bool, modifiers: egui::Modifiers) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    }
}

fn click(ctx: &egui::Context, studio: &mut Studio, pos: Pos2, modifiers: egui::Modifiers) {
    frame(ctx, studio, vec![Event::PointerMoved(pos)], modifiers);
    frame(ctx, studio, vec![button(pos, true, modifiers)], modifiers);
    frame(ctx, studio, vec![button(pos, false, modifiers)], modifiers);
    frame(ctx, studio, vec![], modifiers);
}

fn notes(studio: &Studio, clip_id: u64) -> Vec<MidiNote> {
    let clip = studio
        .project
        .tracks
        .iter()
        .flat_map(|t| t.all_clips())
        .find(|c| c.id == clip_id)
        .unwrap();
    let ClipKind::Midi(midi) = &clip.kind else {
        panic!("midi clip")
    };
    midi.notes.clone()
}

fn observe(studio: &mut Studio) {
    studio
        .history
        .observe(&mut studio.project, EditorSelection::default(), false);
}

#[test]
fn step_overdub_guard_preserves_recording_and_targets_only_the_recorded_clip() {
    for session in [false, true] {
        let (mut studio, ctx, track, arrangement_clip) = drum_studio();
        let scene = studio.project.session.as_ref().unwrap().scenes[0];
        let mut other = studio
            .project
            .track_mut(track)
            .unwrap()
            .clips
            .iter()
            .find(|clip| clip.id == arrangement_clip)
            .unwrap()
            .clone();
        other.id = arrangement_clip + 1;
        let target = if session {
            studio
                .project
                .track_mut(track)
                .unwrap()
                .session_slots
                .insert(scene, other);
            studio.selected_clip = Some(arrangement_clip + 1);
            studio.session_slot = Some((track, scene));
            studio.view = View::Session;
            arrangement_clip + 1
        } else {
            studio.project.track_mut(track).unwrap().clips.push(other);
            arrangement_clip
        };
        let unrelated = if session {
            arrangement_clip
        } else {
            arrangement_clip + 1
        };
        studio.history = ProjectHistory::new(&studio.project);
        let none = egui::Modifiers::NONE;
        frame(&ctx, &mut studio, vec![], none);
        let geometry = studio.step_ui.geometry;
        click(&ctx, &mut studio, geometry.cell_center(0, 0), none);
        let before = notes(&studio, target);
        let mut take = MidiTake::new(track, 0, 48_000, studio.playback_tempo_map().clone());
        if session {
            studio.session_record_target = Some(SessionRecordTarget {
                track,
                scene,
                overdub: Some(target),
                bars: None,
            });
        } else {
            take.overdub_clip = Some(target);
        }
        studio.midi_take = Some(take);

        click(&ctx, &mut studio, geometry.cell_center(0, 1), none);
        assert_eq!(notes(&studio, target), before, "grid edit during overdub");
        assert!(
            studio
                .error
                .as_deref()
                .unwrap()
                .contains("overdubbing this clip")
        );
        let low = Pos2::new(
            geometry.cell_center(0, 0).x,
            geometry.vel_top + STEP_VEL_H - 4.0,
        );
        click(&ctx, &mut studio, low, none);
        assert_eq!(
            notes(&studio, target),
            before,
            "velocity edit during overdub"
        );
        let on_key = Pos2::new(
            geometry.origin.x - 76.0,
            geometry.origin.y + 0.5 * geometry.row_h,
        );
        frame(&ctx, &mut studio, vec![Event::PointerMoved(on_key)], none);
        frame(&ctx, &mut studio, vec![button(on_key, true, none)], none);
        studio.error = None;
        frame(&ctx, &mut studio, vec![button(on_key, false, none)], none);
        assert_eq!(notes(&studio, target), before, "half-fill during overdub");
        assert!(studio.error.is_some(), "pointer half-fill is rejected");
        let half_fill_id = ctx
            .interaction_snapshot(|interaction| interaction.clicked)
            .expect("half-fill key received the click");
        assert!(
            ctx.read_response(half_fill_id)
                .unwrap()
                .rect
                .contains(on_key)
        );
        ctx.memory_mut(|memory| memory.request_focus(half_fill_id));
        studio.error = None;
        frame(
            &ctx,
            &mut studio,
            vec![Event::Key {
                key: egui::Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: none,
            }],
            none,
        );
        assert_eq!(
            notes(&studio, target),
            before,
            "keyboard half-fill during overdub"
        );
        assert!(studio.error.is_some(), "keyboard activation is rejected");

        let mut performance = before[0].step;
        performance.probability = 50;
        studio.set_step_performance(target, 36, 0, performance);
        assert!(!studio.repeat_step_hit(target, 36, 0, PPQ / 4, 2));
        assert_eq!(notes(&studio, target), before, "step menu during overdub");
        assert!(studio.midi_take.is_some(), "recording must remain active");
        assert!(studio.step_edit(unrelated, 36, 0, PPQ / 4, StepOp::Set(100)));

        studio.midi_take.as_mut().unwrap().overdub_clip = None;
        studio.session_record_target = None;
        assert!(
            studio.step_edit(target, 36, PPQ / 4, PPQ / 4, StepOp::Set(100)),
            "a non-overdub MIDI take must not block editing"
        );
        assert!(studio.midi_take.is_some());
    }
}

#[test]
fn batched_step_bank_click_counts_once_for_change_and_same_value() {
    use egui::{Event, PointerButton, Pos2, RawInput};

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

    let (mut studio, ctx, _, _) = drum_studio();
    let draw = |studio: &mut Studio, events: Vec<Event>| -> egui::FullOutput {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 600.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let (track_id, clip) = studio
                        .selected_clip_pair()
                        .map(|(track, clip)| (track.id, clip.clone()))
                        .unwrap();
                    studio.step_editor(ui, track_id, &clip);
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
    let click_split = |studio: &mut Studio, pos: Pos2| {
        let _ = draw(studio, vec![Event::PointerMoved(pos)]);
        let _ = draw(studio, vec![button(pos, true)]);
        let _ = draw(studio, vec![button(pos, false)]);
    };
    let click_batched = |studio: &mut Studio, pos: Pos2| {
        let _ = draw(
            studio,
            vec![
                Event::PointerMoved(pos),
                button(pos, true),
                button(pos, false),
            ],
        );
    };

    let output = draw(&mut studio, vec![]);
    let bank_a = text_centers(&output, "bank A")[0];
    click_split(&mut studio, bank_a);
    let popup = draw(&mut studio, vec![]);
    let d_items = text_centers(&popup, "bank D");
    let bank_d = *d_items.iter().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
    let nav_before = studio.library.pad_load.selection_nav;
    click_batched(&mut studio, bank_d);
    assert_eq!(studio.drum_ui.bank, DrumBank::D);
    assert_eq!(
        studio.library.pad_load.selection_nav,
        nav_before + 1,
        "one-frame batched bank selection counts once"
    );

    let output = draw(&mut studio, vec![]);
    let bank_d_button = text_centers(&output, "bank D")[0];
    click_split(&mut studio, bank_d_button);
    let popup = draw(&mut studio, vec![]);
    let d_items = text_centers(&popup, "bank D");
    let current_d = *d_items.iter().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
    let nav_before = studio.library.pad_load.selection_nav;
    click_batched(&mut studio, current_d);
    assert_eq!(studio.drum_ui.bank, DrumBank::D);
    assert_eq!(
        studio.library.pad_load.selection_nav,
        nav_before + 1,
        "batched same-value bank click counts once"
    );
}

#[test]
fn explicit_step_grid_bank_click_advances_shared_pad_navigation() {
    use egui::{Event, PointerButton, Pos2, RawInput};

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

    let (mut studio, ctx, _, _) = drum_studio();
    let draw = |studio: &mut Studio, events: Vec<Event>| -> egui::FullOutput {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 600.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let (track_id, clip) = studio
                        .selected_clip_pair()
                        .map(|(track, clip)| (track.id, clip.clone()))
                        .unwrap();
                    studio.step_editor(ui, track_id, &clip);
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
    let _ = draw(&mut studio, vec![]);
    assert_eq!(studio.library.pad_load.selection_nav, 0);
    let output = draw(&mut studio, vec![]);
    let bank_button = text_centers(&output, "bank A")[0];
    click(&mut studio, bank_button);
    let popup = draw(&mut studio, vec![]);
    let d_items = text_centers(&popup, "bank D");
    assert!(!d_items.is_empty(), "step bank picker popup is visible");
    let bank_d = *d_items.iter().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
    click(&mut studio, bank_d);
    assert_eq!(studio.drum_ui.bank, DrumBank::D);
    assert_eq!(studio.library.pad_load.selection_nav, 1);
    let output = draw(&mut studio, vec![]);
    assert_eq!(
        studio.library.pad_load.selection_nav, 1,
        "shared bank assignment on stable step frames is not navigation"
    );

    // Same-value bank click still counts as explicit navigation.
    let bank_button = text_centers(&output, "bank D")[0];
    click(&mut studio, bank_button);
    let popup = draw(&mut studio, vec![]);
    let d_items = text_centers(&popup, "bank D");
    let current_d = *d_items.iter().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
    click(&mut studio, current_d);
    assert_eq!(studio.drum_ui.bank, DrumBank::D);
    assert_eq!(studio.library.pad_load.selection_nav, 2);

    // Ordinary step-cell edits are not pad/bank selection navigation.
    let geometry = studio.step_ui.geometry;
    let cell = geometry.cell_center(0, 0);
    let nav = studio.library.pad_load.selection_nav;
    let _ = draw(&mut studio, vec![Event::PointerMoved(cell)]);
    let _ = draw(&mut studio, vec![button(cell, true)]);
    let _ = draw(&mut studio, vec![button(cell, false)]);
    let _ = draw(&mut studio, vec![]);
    assert_eq!(studio.library.pad_load.selection_nav, nav);
}

#[test]
fn drum_sequencer_tab_shares_notes_and_respects_multi_frozen_and_session_targets() {
    let (mut studio, ctx, track, clip) = drum_studio();
    studio.clear_arrangement_selection();
    let original = studio.project.clone();
    studio.select_detail_tab(Detail::DrumSequencer, false);
    assert!(studio.drum_entry() == DrumEntry::ChooseClip);
    assert_eq!(studio.project, original);

    studio.select_arrangement_clip(track, clip, false, false);
    studio.select_detail_tab(Detail::DrumSequencer, false);
    assert_eq!(studio.displayed_detail(), Detail::DrumSequencer);
    let before_navigation = studio.project.clone();
    studio.dirty = false;
    studio.select_detail_tab(Detail::Channel, true);
    studio.select_detail_tab(Detail::Mixer, false);
    studio.select_detail_tab(Detail::Clip, false);
    assert_eq!(studio.displayed_detail(), Detail::Clip);
    studio.select_detail_tab(Detail::DrumSequencer, false);
    assert_eq!(studio.displayed_detail(), Detail::DrumSequencer);
    assert_eq!(
        studio.project, before_navigation,
        "cycling editors is view-only"
    );
    assert!(!studio.dirty);
    studio.select_detail_tab(Detail::Channel, true);
    studio.select_detail_tab(Detail::Clip, true);
    assert_eq!(studio.displayed_detail(), Detail::Clip);
    assert_eq!(
        studio.project, before_navigation,
        "entering from Channel is view-only"
    );
    studio.select_detail_tab(Detail::DrumSequencer, false);
    let before_hits = notes(&studio, clip);
    let geometry_frame = |studio: &mut Studio, events, modifiers| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| studio.detail_panel(ctx),
        )
    };
    geometry_frame(&mut studio, vec![], egui::Modifiers::NONE);
    let output = geometry_frame(&mut studio, vec![], egui::Modifiers::NONE);
    let tab = |label| {
        output
            .shapes
            .iter()
            .find_map(|clipped| {
                if let egui::Shape::Text(text) = &clipped.shape
                    && text.galley.text() == label
                {
                    Some(text.visual_bounding_rect().center())
                } else {
                    None
                }
            })
            .unwrap()
    };
    let piano = tab("PIANO ROLL / CLIP");
    let drum = tab("DRUM SEQUENCER");
    let channel = tab("CHANNEL");
    assert!(piano.x < drum.x && drum.x < channel.x);
    assert!((piano.y - drum.y).abs() < 3.0 && (drum.y - channel.y).abs() < 3.0);

    let grid = studio.step_ui.geometry;
    for (step, modifiers) in [(0, egui::Modifiers::NONE), (2, egui::Modifiers::SHIFT)] {
        let at = grid.cell_center(0, step);
        geometry_frame(
            &mut studio,
            vec![Event::PointerMoved(at), button(at, true, modifiers)],
            modifiers,
        );
        geometry_frame(&mut studio, vec![button(at, false, modifiers)], modifiers);
    }
    let edited = notes(&studio, clip);
    assert_eq!(edited.len(), before_hits.len() + 2);
    assert!(edited[0].velocity < edited[1].velocity);
    studio.select_detail_tab(Detail::Clip, false);
    assert_eq!(studio.piano_editable_clip().map(|clip| clip.id), Some(clip));
    studio.select_detail_tab(Detail::DrumSequencer, false);
    assert_eq!(notes(&studio, clip), edited);

    let first = studio
        .project
        .tracks
        .iter()
        .find(|t| t.id == track)
        .unwrap()
        .clips[0]
        .id;
    studio.select_arrangement_clip(track, first, true, false);
    studio.select_detail_tab(Detail::DrumSequencer, false);
    assert!(studio.drum_entry() == DrumEntry::Multiple);
    assert!(studio.piano_editable_clip().is_none());

    studio.select_arrangement_clip(track, clip, false, false);
    let track_data = studio.project.track_mut(track).unwrap();
    track_data.frozen = Some(daw_core::FrozenRender {
        path: "frozen.wav".into(),
        frames: 48_000,
    });
    let mut session_clip = track_data
        .clips
        .iter()
        .find(|item| item.id == clip)
        .unwrap()
        .clone();
    session_clip.id = clip + 1;
    assert!(studio.drum_entry() == DrumEntry::Frozen(track));
    studio.select_detail_tab(Detail::DrumSequencer, false);
    assert!(studio.project.track_mut(track).unwrap().frozen.is_some());
    assert_eq!(notes(&studio, clip), edited);

    studio.view = View::Session;
    let scene = studio.project.session.as_ref().unwrap().scenes[0];
    studio.selected_clip = Some(session_clip.id);
    studio
        .project
        .track_mut(track)
        .unwrap()
        .session_slots
        .insert(scene, session_clip);
    studio.show_clip_envelopes = true;
    studio.detail = Detail::Clip;
    assert_eq!(studio.displayed_detail(), Detail::Clip);
    studio.select_detail_tab(Detail::DrumSequencer, false);
    assert_eq!(studio.displayed_detail(), Detail::DrumSequencer);
    assert!(!studio.show_clip_envelopes);
    assert_eq!(notes(&studio, clip + 1), edited);
}

#[test]
fn a_new_drum_clip_opens_in_steps_and_remembers_piano() {
    let (mut studio, _, _, clip_id) = drum_studio();
    let clip = studio.selected_clip_pair().unwrap().1.clone();
    assert!(
        studio.clip_shows_steps(&clip),
        "DRUM RACK clips default to STEPS"
    );
    studio.set_clip_step_view(clip_id, false);
    let clip = studio.selected_clip_pair().unwrap().1.clone();
    assert!(!studio.clip_shows_steps(&clip));
    // The choice is saved with the clip; old clips load without it.
    let ClipKind::Midi(midi) = &clip.kind else {
        unreachable!()
    };
    let json = serde_json::to_string(midi).unwrap();
    assert!(json.contains("step_view"), "{json}");
    let old: MidiClip = serde_json::from_str(r#"{"notes":[]}"#).unwrap();
    assert_eq!(old.step_view, None);
    assert!(
        !serde_json::to_string(&MidiClip::default())
            .unwrap()
            .contains("step_view")
    );
    // A clip on a plain MIDI track never shows steps.
    let mut plain = Studio::with_sample_rate(48_000);
    let any_midi = plain
        .project
        .tracks
        .iter()
        .flat_map(|t| t.clips.iter())
        .find(|c| matches!(c.kind, ClipKind::Midi(_)))
        .cloned()
        .unwrap();
    plain.view = View::Arrangement;
    assert!(!plain.clip_shows_steps(&any_midi));
}

#[test]
fn toggle_adds_one_note_removes_it_and_each_is_one_undo_step() {
    let (mut studio, ctx, _, clip_id) = drum_studio();
    let none = egui::Modifiers::NONE;
    frame(&ctx, &mut studio, vec![], none);
    let geometry = studio.step_ui.geometry;
    assert_eq!(geometry.step_ticks, PPQ / 4, "1/16 by default");
    assert_eq!(geometry.steps, 32, "two bars of 1/16");
    // Row 3 (pad 3, note 38), step 5.
    click(&ctx, &mut studio, geometry.cell_center(2, 4), none);
    let added = notes(&studio, clip_id);
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].pitch, 38);
    assert_eq!(added[0].start.ticks(), 4 * PPQ / 4);
    assert_eq!(added[0].duration.ticks(), PPQ / 4);
    assert_eq!(added[0].velocity, STEP_VELOCITY);
    observe(&mut studio);
    click(&ctx, &mut studio, geometry.cell_center(2, 4), none);
    assert!(
        notes(&studio, clip_id).is_empty(),
        "second click removes it"
    );
    observe(&mut studio);
    let nothing = EditorSelection::default();
    studio.history.undo(&mut studio.project, nothing.clone());
    assert_eq!(notes(&studio, clip_id), added, "undo restores the note");
    studio.history.undo(&mut studio.project, nothing.clone());
    assert!(
        notes(&studio, clip_id).is_empty(),
        "undo removes the added note"
    );
    studio.history.redo(&mut studio.project, nothing.clone());
    assert_eq!(notes(&studio, clip_id), added);
    studio.history.redo(&mut studio.project, nothing);
    assert!(notes(&studio, clip_id).is_empty());
}

#[test]
fn half_fill_lights_every_other_step_and_a_second_press_clears() {
    let step = PPQ / 4;
    let clip = 16 * step;
    let mut notes = vec![
        MidiNote {
            expression: None,
            pitch: 36,
            start: MusicalTime::from_ticks(3 * step),
            duration: MusicalTime::from_ticks(step),
            velocity: 90,
            muted: false,
            step: Default::default(),
        },
        MidiNote {
            expression: None,
            pitch: 38,
            start: MusicalTime::from_ticks(0),
            duration: MusicalTime::from_ticks(step),
            velocity: 90,
            muted: false,
            step: Default::default(),
        },
    ];
    assert!(apply_half_fill(
        &mut notes,
        36,
        step,
        clip,
        false,
        STEP_VELOCITY
    ));
    let mine: Vec<i64> = notes
        .iter()
        .filter(|n| n.pitch == 36)
        .map(|n| n.start.ticks() / step)
        .collect();
    assert_eq!(mine.len(), 8, "8 of 16 lit");
    assert!(mine.iter().all(|s| s % 2 == 0), "on-beat: steps 1, 3, 5...");
    assert_eq!(
        notes.iter().filter(|n| n.pitch == 38).count(),
        1,
        "other pads are untouched"
    );
    assert!(
        half_fill_matches(&notes, 36, step, clip, false)
            && !half_fill_matches(&notes, 36, step, clip, true)
    );
    // The other variant replaces it with the odd steps.
    assert!(apply_half_fill(
        &mut notes,
        36,
        step,
        clip,
        true,
        STEP_VELOCITY
    ));
    let mine: Vec<i64> = notes
        .iter()
        .filter(|n| n.pitch == 36)
        .map(|n| n.start.ticks() / step)
        .collect();
    assert_eq!(mine.len(), 8);
    assert!(
        mine.iter().all(|s| s % 2 == 1),
        "off-beat: steps 2, 4, 6..."
    );
    // Pressing it again clears the pad.
    assert!(apply_half_fill(
        &mut notes,
        36,
        step,
        clip,
        true,
        STEP_VELOCITY
    ));
    assert!(notes.iter().all(|n| n.pitch != 36));
}

#[test]
fn half_fill_keys_in_the_pad_row_fill_the_clip_and_undo_in_one_step() {
    let (mut studio, ctx, _, clip_id) = drum_studio();
    let none = egui::Modifiers::NONE;
    frame(&ctx, &mut studio, vec![], none);
    let g = studio.step_ui.geometry;
    let key_y = g.cell_center(2, 0).y;
    // The snare's row (note 38): the ON key, then the OFF key.
    click(&ctx, &mut studio, Pos2::new(g.origin.x - 76.0, key_y), none);
    let on = notes(&studio, clip_id);
    assert_eq!(on.len(), 16, "two bars of 1/16 = 32 steps, half lit");
    assert!(
        on.iter()
            .all(|n| n.pitch == 38 && (n.start.ticks() / (PPQ / 4)) % 2 == 0)
    );
    observe(&mut studio);
    click(&ctx, &mut studio, Pos2::new(g.origin.x - 43.0, key_y), none);
    assert!(
        notes(&studio, clip_id)
            .iter()
            .all(|n| (n.start.ticks() / (PPQ / 4)) % 2 == 1)
    );
    observe(&mut studio);
    studio
        .history
        .undo(&mut studio.project, EditorSelection::default());
    assert_eq!(notes(&studio, clip_id), on, "one undo step per press");
}

#[test]
fn repeat_is_its_own_undo_and_refused_while_a_note_edit_waits() {
    let (mut studio, _ctx, track, clip) = drum_studio();
    let pitch = DrumBank::A.note(0).unwrap();
    let step = StepDivision::Sixteenth.ticks();
    assert!(studio.step_edit(clip, pitch, 0, step, StepOp::Set(60)));
    studio.history = ProjectHistory::new(&studio.project);
    let original = studio.project.clone();

    studio.piano_lanes.preview_refused = true;
    assert!(!studio.recorded_step_edit(clip, 3, |studio| {
        studio.repeat_step_hit(clip, pitch, 0, step, 3)
    }));
    assert_eq!(studio.project, original);
    assert!(studio.error.is_some());
    studio.piano_lanes.preview_refused = false;

    studio
        .project
        .track_mut(track)
        .unwrap()
        .name
        .push_str(" editing");
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection.clone(), true);
    assert!(studio.recorded_step_edit(clip, 3, |studio| {
        studio.repeat_step_hit(clip, pitch, 0, step, 3)
    }));
    assert_eq!(notes(&studio, clip).len(), 3);
    assert_eq!(studio.history.undo_len(), 1);
    studio
        .history
        .observe(&mut studio.project, selection.clone(), false);
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(notes(&studio, clip).len(), 3);
    studio.history.undo(&mut studio.project, selection);
    assert_eq!(studio.project, original);
}

#[test]
fn half_fill_keeps_unrelated_text_as_a_separate_undo() {
    let (mut studio, ctx, track, clip) = drum_studio();
    studio.history = ProjectHistory::new(&studio.project);
    let original_name = studio.project.track_mut(track).unwrap().name.clone();
    studio
        .project
        .track_mut(track)
        .unwrap()
        .name
        .push_str(" editing");
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection.clone(), true);

    frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
    let g = studio.step_ui.geometry;
    let on_key = Pos2::new(g.origin.x - 76.0, g.origin.y + 0.5 * g.row_h);
    click(&ctx, &mut studio, on_key, egui::Modifiers::NONE);
    let filled = notes(&studio, clip);
    assert!(!filled.is_empty());
    assert_eq!(studio.history.undo_len(), 1);
    assert!(studio.history.pending.is_some());

    studio
        .history
        .observe(&mut studio.project, selection.clone(), false);
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(studio.project.track_mut(track).unwrap().name, original_name);
    assert_eq!(notes(&studio, clip), filled);
    studio.history.undo(&mut studio.project, selection.clone());
    assert!(notes(&studio, clip).is_empty());
    studio.history.redo(&mut studio.project, selection.clone());
    assert_eq!(notes(&studio, clip), filled);
    studio.history.redo(&mut studio.project, selection);
    assert!(
        studio
            .project
            .track_mut(track)
            .unwrap()
            .name
            .ends_with(" editing")
    );
}

#[test]
fn half_fill_in_six_eight_targets_only_the_active_bank() {
    let (mut studio, ctx, track_id, clip_id) = drum_studio();
    let none = egui::Modifiers::NONE;
    let meter = TimeSignature::new(6, 8).unwrap();
    studio.project.time_signature = meter;
    studio
        .project
        .track_mut(track_id)
        .unwrap()
        .clips
        .iter_mut()
        .find(|clip| clip.id == clip_id)
        .unwrap()
        .duration = MusicalTime::from_ticks(bar_ticks_for(meter));
    studio.history = ProjectHistory::new(&studio.project);
    frame(&ctx, &mut studio, vec![], none);
    let g = studio.step_ui.geometry;
    assert_eq!(g.steps, 12);
    click(&ctx, &mut studio, g.cell_center(0, 0), none);
    observe(&mut studio);
    let bank_a = notes(&studio, clip_id);
    studio.drum_ui.bank = DrumBank::D;
    frame(&ctx, &mut studio, vec![], none);
    let g = studio.step_ui.geometry;
    let on_key = Pos2::new(g.origin.x - 76.0, g.origin.y + 0.5 * g.row_h);
    click(&ctx, &mut studio, on_key, none);
    let on = notes(&studio, clip_id);
    assert_eq!(
        on.iter()
            .filter(|n| n.pitch == 84)
            .map(|n| n.start.ticks() / (PPQ / 4))
            .collect::<Vec<_>>(),
        vec![0, 2, 4, 6, 8, 10]
    );
    assert!(on.contains(&bank_a[0]));
    observe(&mut studio);
    click(&ctx, &mut studio, on_key, none);
    assert_eq!(notes(&studio, clip_id), bank_a);
    observe(&mut studio);
    studio
        .history
        .undo(&mut studio.project, EditorSelection::default());
    assert_eq!(notes(&studio, clip_id), on);
}

#[test]
fn shift_click_accents_and_paint_over_eight_cells_is_one_undo_step() {
    let (mut studio, ctx, _, clip_id) = drum_studio();
    let none = egui::Modifiers::NONE;
    frame(&ctx, &mut studio, vec![], none);
    let geometry = studio.step_ui.geometry;
    // Paint kick (row 0) over steps 0..8 in one drag.
    frame(
        &ctx,
        &mut studio,
        vec![Event::PointerMoved(geometry.cell_center(0, 0))],
        none,
    );
    frame(
        &ctx,
        &mut studio,
        vec![button(geometry.cell_center(0, 0), true, none)],
        none,
    );
    frame(
        &ctx,
        &mut studio,
        vec![Event::PointerMoved(geometry.cell_center(0, 7))],
        none,
    );
    frame(
        &ctx,
        &mut studio,
        vec![Event::PointerMoved(geometry.cell_center(0, 3))],
        none,
    );
    let outside = geometry.cell_center(0, 7) - Vec2::new(0.0, geometry.row_h * 2.0);
    frame(&ctx, &mut studio, vec![button(outside, false, none)], none);
    frame(&ctx, &mut studio, vec![], none);
    let painted = notes(&studio, clip_id);
    assert_eq!(painted.len(), 8);
    let mut starts: Vec<i64> = painted.iter().map(|n| n.start.ticks()).collect();
    starts.sort_unstable();
    assert_eq!(starts, (0..8).map(|s| s * PPQ / 4).collect::<Vec<_>>());
    assert!(painted.iter().all(|n| n.pitch == 36));
    observe(&mut studio);
    studio
        .history
        .undo(&mut studio.project, EditorSelection::default());
    assert!(
        notes(&studio, clip_id).is_empty(),
        "the whole stroke is one undo step"
    );
    studio
        .history
        .redo(&mut studio.project, EditorSelection::default());
    // Shift-click on an empty step adds an accent; on a lit step it toggles.
    let shift = egui::Modifiers::SHIFT;
    click(&ctx, &mut studio, geometry.cell_center(1, 12), shift);
    let accent = notes(&studio, clip_id)
        .into_iter()
        .find(|n| n.pitch == 37)
        .unwrap();
    assert_eq!(accent.velocity, STEP_ACCENT);
    click(&ctx, &mut studio, geometry.cell_center(0, 3), shift);
    let kick = notes(&studio, clip_id)
        .into_iter()
        .find(|n| n.pitch == 36 && n.start.ticks() == 3 * PPQ / 4)
        .unwrap();
    assert_eq!(kick.velocity, STEP_ACCENT);
}

#[test]
fn off_grid_notes_show_dim_are_never_moved_and_click_deletes_them() {
    let (mut studio, ctx, track_id, clip_id) = drum_studio();
    let off = MidiNote {
        expression: None,
        step: Default::default(),
        pitch: 42,
        start: MusicalTime::from_ticks(PPQ / 4 * 6 + 17),
        duration: MusicalTime::from_ticks(30),
        velocity: 88,
        muted: false,
    };
    if let Some(clip) = studio
        .project
        .track_mut(track_id)
        .unwrap()
        .clips
        .iter_mut()
        .find(|c| c.id == clip_id)
        && let ClipKind::Midi(midi) = &mut clip.kind
    {
        midi.notes.push(off.clone());
    }
    studio.history = ProjectHistory::new(&studio.project);
    let none = egui::Modifiers::NONE;
    frame(&ctx, &mut studio, vec![], none);
    let geometry = studio.step_ui.geometry;
    assert!(matches!(
        step_cell(&notes(&studio, clip_id), 42, PPQ / 4 * 6, PPQ / 4, 8 * PPQ),
        StepCell::OffGrid { .. }
    ));
    // Unrelated edits (same row, neighbour step; another row same step).
    let hat_row = 42 - 36;
    click(&ctx, &mut studio, geometry.cell_center(hat_row, 5), none);
    click(&ctx, &mut studio, geometry.cell_center(hat_row, 7), none);
    click(&ctx, &mut studio, geometry.cell_center(0, 6), none);
    assert!(
        notes(&studio, clip_id).contains(&off),
        "the off-grid hat is untouched"
    );
    assert_eq!(notes(&studio, clip_id).len(), 4);
    // Clicking its cell deletes it, adds nothing.
    click(&ctx, &mut studio, geometry.cell_center(hat_row, 6), none);
    let after = notes(&studio, clip_id);
    assert!(!after.contains(&off));
    assert_eq!(after.len(), 3);
    assert!(
        !after
            .iter()
            .any(|n| n.pitch == 42 && (PPQ / 4 * 6..PPQ / 4 * 7).contains(&n.start.ticks()))
    );
}

#[test]
fn grid_1_32_and_1_8_map_clicks_to_the_right_ticks() {
    for (grid, step_ticks, steps) in [
        (StepDivision::ThirtySecond, PPQ / 8, 64),
        (StepDivision::Eighth, PPQ / 2, 16),
    ] {
        let (mut studio, ctx, _, clip_id) = drum_studio();
        studio.set_step_division(grid);
        let none = egui::Modifiers::NONE;
        frame(&ctx, &mut studio, vec![], none);
        let geometry = studio.step_ui.geometry;
        assert_eq!(geometry.step_ticks, step_ticks);
        assert_eq!(geometry.steps, steps);
        click(&ctx, &mut studio, geometry.cell_center(1, 5), none);
        let added = notes(&studio, clip_id);
        assert_eq!(added.len(), 1, "{grid:?}");
        assert_eq!(added[0].start.ticks(), 5 * step_ticks, "{grid:?}");
        assert_eq!(added[0].duration.ticks(), step_ticks, "{grid:?}");
        assert_eq!(added[0].pitch, 37);
    }
}

#[test]
fn bank_d_steps_write_only_the_selected_bank_notes() {
    let (mut studio, ctx, _, clip_id) = drum_studio();
    let none = egui::Modifiers::NONE;
    frame(&ctx, &mut studio, vec![], none);
    let cell = studio.step_ui.geometry.cell_center(0, 0);
    click(&ctx, &mut studio, cell, none);
    studio.drum_ui.bank = DrumBank::D;
    frame(&ctx, &mut studio, vec![], none);
    let cell = studio.step_ui.geometry.cell_center(15, 1);
    click(&ctx, &mut studio, cell, none);
    let notes = notes(&studio, clip_id);
    assert_eq!(notes.len(), 2);
    assert!(
        notes
            .iter()
            .any(|note| note.pitch == 36 && note.start.ticks() == 0)
    );
    assert!(
        notes
            .iter()
            .any(|note| note.pitch == 99 && note.start.ticks() == PPQ / 4)
    );
}

#[test]
fn step_density_is_independent_of_arrangement_grid() {
    let dir = std::env::temp_dir().join(format!("rusty-step-density-{}", std::process::id()));
    let (mut studio, ctx, track_id, clip_id) = drum_studio();
    studio.settings = AppSettings::load(Some(dir.clone()));
    let (migrated, result) = StepDivision::load(&studio.settings, ArrangeGrid::ThirtySecond);
    result.unwrap();
    assert_eq!(migrated, StepDivision::ThirtySecond);

    let clip = studio
        .project
        .track_mut(track_id)
        .unwrap()
        .clips
        .iter_mut()
        .find(|clip| clip.id == clip_id)
        .unwrap();
    clip.duration = MusicalTime::from_ticks(4 * PPQ);
    let before = serde_json::to_vec(&studio.project).unwrap();
    let undo_len = studio.history.undo_len();
    studio.set_step_division(migrated);
    for grid in [ArrangeGrid::Bar, ArrangeGrid::Quarter] {
        studio.grid = grid;
        frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
        assert_eq!(studio.step_ui.geometry.step_ticks, 120);
        assert_eq!(studio.step_ui.geometry.steps, 32);
    }
    let reopened = AppSettings::load(Some(dir.clone()));
    assert_eq!(
        StepDivision::load(&reopened, ArrangeGrid::Quarter).0,
        migrated
    );
    assert_eq!(serde_json::to_vec(&studio.project).unwrap(), before);
    assert_eq!(studio.history.undo_len(), undo_len);

    studio.set_step_division(StepDivision::Sixteenth);
    for (numerator, denominator, columns) in [(4, 4, 16), (6, 8, 12), (7, 8, 14)] {
        let meter = TimeSignature::new(numerator, denominator).unwrap();
        let clip = studio
            .project
            .track_mut(track_id)
            .unwrap()
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .unwrap();
        clip.duration = MusicalTime::from_ticks(bar_ticks_for(meter));
        frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
        assert_eq!(studio.step_ui.geometry.steps, columns);
    }

    write_pref(Some(&dir), StepDivision::FILE, "invalid").unwrap();
    assert_eq!(
        StepDivision::load(&reopened, ArrangeGrid::Quarter).0,
        StepDivision::Sixteenth
    );
    assert_eq!(
        StepDivision::from_legacy_arrange_grid(ArrangeGrid::Half),
        StepDivision::Sixteenth
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn velocity_strip_drag_sets_the_selected_pads_steps_in_one_undo_step() {
    let (mut studio, ctx, _, clip_id) = drum_studio();
    let none = egui::Modifiers::NONE;
    frame(&ctx, &mut studio, vec![], none);
    let g = studio.step_ui.geometry;
    click(&ctx, &mut studio, g.cell_center(0, 0), none);
    click(&ctx, &mut studio, g.cell_center(0, 1), none);
    observe(&mut studio);
    assert_eq!(studio.step_ui.selected_pad, 0);
    let bottom = g.vel_top + STEP_VEL_H;
    let low = Pos2::new(g.cell_center(0, 0).x, bottom - 4.0);
    frame(&ctx, &mut studio, vec![Event::PointerMoved(low)], none);
    frame(&ctx, &mut studio, vec![button(low, true, none)], none);
    let low2 = Pos2::new(g.cell_center(0, 1).x, bottom - 4.0);
    frame(&ctx, &mut studio, vec![Event::PointerMoved(low2)], none);
    frame(&ctx, &mut studio, vec![button(low2, false, none)], none);
    frame(&ctx, &mut studio, vec![], none);
    let after = notes(&studio, clip_id);
    assert_eq!(after.len(), 2);
    assert!(after.iter().all(|n| n.velocity < 20), "{after:?}");
    observe(&mut studio);
    studio
        .history
        .undo(&mut studio.project, EditorSelection::default());
    assert!(
        notes(&studio, clip_id)
            .iter()
            .all(|n| n.velocity == STEP_VELOCITY),
        "one undo step"
    );
}

#[test]
fn m_key_mutes_the_drum_rack_pad_and_a_pad_click_selects_its_row() {
    let (mut studio, ctx, track_id, _) = drum_studio();
    let none = egui::Modifiers::NONE;
    frame(&ctx, &mut studio, vec![], none);
    let g = studio.step_ui.geometry;
    let header_right = g.origin.x;
    let muted = |studio: &Studio| {
        studio
            .project
            .tracks
            .iter()
            .find(|t| t.id == track_id)
            .and_then(|t| t.instrument.as_ref())
            .and_then(|i| i.drum_rack.as_ref())
            .map(|rack| rack.pads[4].muted)
            .unwrap()
    };
    assert!(!muted(&studio));
    click(
        &ctx,
        &mut studio,
        Pos2::new(header_right - 13.0, g.cell_center(4, 0).y),
        none,
    );
    assert!(muted(&studio), "M mutes pad 5 in the drum rack itself");
    click(
        &ctx,
        &mut studio,
        Pos2::new(header_right - 13.0, g.cell_center(4, 0).y),
        none,
    );
    assert!(!muted(&studio));
    click(
        &ctx,
        &mut studio,
        Pos2::new(header_right - STEP_HEADER_W + 30.0, g.cell_center(6, 0).y),
        none,
    );
    assert_eq!(studio.step_ui.selected_pad, 6);
    assert!(
        studio.step_ui.audition.is_none(),
        "audition ends when the pointer lifts"
    );
}

#[test]
fn step_meter_groups_compound_beats_and_follows_clip_meter_changes() {
    let (mut studio, ctx, track, clip_id) = drum_studio();
    let six_eight = TimeSignature::new(6, 8).unwrap();
    let seven_eight = TimeSignature::new(7, 8).unwrap();
    let four_four = TimeSignature::new(4, 4).unwrap();
    let step = StepDivision::Sixteenth.ticks();
    assert_eq!(step_group_ticks(six_eight) / step, 6);
    assert_eq!(step_group_ticks(seven_eight) / step, 2);
    assert_eq!(step_group_ticks(four_four) / step, 4);
    studio.project.time_signature = six_eight;
    studio.project.meter_changes = vec![(1, seven_eight)];
    let clip = studio
        .project
        .track_mut(track)
        .unwrap()
        .clips
        .iter_mut()
        .find(|clip| clip.id == clip_id)
        .unwrap();
    clip.start = MusicalTime::ZERO;
    clip.duration = MusicalTime::from_ticks(bar_ticks_for(six_eight) + bar_ticks_for(seven_eight));
    let clip = clip.clone();
    let (timeline, origin, _) = studio.step_meter_timeline(track, &clip);
    assert_eq!(timeline.bar_at_tick(origin).2, six_eight);
    assert_eq!(timeline.bar_at_tick(origin + 12 * step).2, seven_eight);
    frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
    assert_eq!(studio.step_ui.geometry.steps, 26);
}

#[test]
fn repeat_step_records_ordinary_notes_restoreable_in_one_undo() {
    let (mut studio, _, _, clip) = drum_studio();
    let step = StepDivision::Sixteenth.ticks();
    assert!(studio.step_edit(clip, 36, 0, step, StepOp::Set(88)));
    assert!(studio.step_edit(clip, 37, 0, step, StepOp::Set(113)));
    observe(&mut studio);
    let before = notes(&studio, clip);
    assert!(studio.repeat_step_hit(clip, 36, 0, step, 3));
    assert!(!studio.repeat_step_hit(clip, 36, 0, step, 2));
    let result = notes(&studio, clip);
    assert_eq!(
        result
            .iter()
            .filter(|n| n.pitch == 36)
            .map(|n| n.start.ticks())
            .collect::<Vec<_>>(),
        [0, step / 3, 2 * step / 3]
    );
    assert_eq!(
        result.iter().find(|n| n.pitch == 37),
        before.iter().find(|n| n.pitch == 37)
    );
    let json = daw_core::project_to_json(&studio.project, true).unwrap();
    let restored = daw_core::load_project_bytes(&json).unwrap().project;
    let restored_clip = restored
        .tracks
        .iter()
        .flat_map(|track| track.all_clips())
        .find(|candidate| candidate.id == clip)
        .unwrap();
    let ClipKind::Midi(midi) = &restored_clip.kind else {
        panic!("expected MIDI clip")
    };
    assert_eq!(midi.notes, result);
    observe(&mut studio);
    studio
        .history
        .undo(&mut studio.project, EditorSelection::default());
    assert_eq!(notes(&studio, clip), before);
}

#[test]
fn step_bar_palette_follows_musical_bars_across_meters_and_scroll() {
    let four = TimeSignature::new(4, 4).unwrap();
    let three = TimeSignature::new(3, 4).unwrap();
    let six = TimeSignature::new(6, 8).unwrap();
    let five = TimeSignature::new(5, 4).unwrap();
    let timeline = daw_core::meter::MeterTimeline::new(four, &[(2, three), (4, six), (6, five)]);
    let origin = timeline.start_tick(1).unwrap() + PPQ;
    let first = timeline.bar_at_tick(origin).0;
    assert_eq!(first, 1);
    for bar_count in [1, 4, 5, 6, 9] {
        let partial_end = timeline.start_tick(first + bar_count - 1).unwrap() + PPQ / 2;
        let end = partial_end.max(origin + PPQ / 2);
        for division in [
            StepDivision::Eighth,
            StepDivision::Sixteenth,
            StepDivision::ThirtySecond,
        ] {
            let step = division.ticks();
            let colors = (origin..end)
                .step_by(step as usize)
                .map(|tick| step_bar_color(timeline.bar_at_tick(tick).0 - first))
                .collect::<Vec<_>>();
            let scrolled = colors.len() / 2;
            let tick = origin + scrolled as i64 * step;
            assert_eq!(
                colors[scrolled],
                step_bar_color(timeline.bar_at_tick(tick).0 - first)
            );
            assert_eq!(colors[0], step_bar_color(0));
            assert_eq!(*colors.last().unwrap(), step_bar_color(bar_count - 1));
        }
    }
    let colors = (0..6).map(step_bar_color).collect::<Vec<_>>();
    for (index, color) in colors.iter().enumerate() {
        assert!(!colors[..index].contains(color));
    }
    assert_eq!(step_bar_color(6), step_bar_color(0));
    assert_ne!(step_bar_color(6), step_bar_color(5));
}

#[test]
fn fast_reverse_erase_preserves_other_banks_and_untouched_step_settings() {
    let (mut studio, ctx, _, clip) = drum_studio();
    studio.drum_ui.bank = DrumBank::D;
    let bank_d = DrumBank::D.note(0).unwrap();
    let other_bank = DrumBank::A.note(0).unwrap();
    let step = StepDivision::Sixteenth.ticks();
    for index in 0..=7 {
        let at = index * step;
        assert!(studio.step_edit(clip, bank_d, at, step, StepOp::Set(70)));
        studio.set_step_performance(
            clip,
            bank_d,
            at,
            daw_core::StepPerformance {
                probability: 64,
                offset_ticks: -19,
                ..Default::default()
            },
        );
    }
    assert!(studio.step_edit(clip, other_bank, 3 * step, step, StepOp::Set(113)));
    observe(&mut studio);
    let before = notes(&studio, clip);
    let none = egui::Modifiers::NONE;
    frame(&ctx, &mut studio, vec![], none);
    let geometry = studio.step_ui.geometry;
    let end = geometry.cell_center(0, 6);
    frame(
        &ctx,
        &mut studio,
        vec![Event::PointerMoved(end), button(end, true, none)],
        none,
    );
    frame(
        &ctx,
        &mut studio,
        vec![Event::PointerMoved(geometry.cell_center(0, 1))],
        none,
    );
    frame(
        &ctx,
        &mut studio,
        vec![Event::PointerMoved(geometry.cell_center(0, 4))],
        none,
    );
    let outside = end - Vec2::new(0.0, geometry.row_h * 2.0);
    frame(&ctx, &mut studio, vec![button(outside, false, none)], none);
    observe(&mut studio);
    let expected = before
        .iter()
        .filter(|note| note.pitch != bank_d || !(step..=6 * step).contains(&note.start.ticks()))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(notes(&studio, clip), expected);
    studio
        .history
        .undo(&mut studio.project, EditorSelection::default());
    assert_eq!(notes(&studio, clip), before);
}

#[test]
fn step_row_volume_reaches_pad_from_wheel_keys_double_click_and_undo() {
    let (mut studio, ctx, track, _) = drum_studio();
    let none = egui::Modifiers::NONE;
    let shift = egui::Modifiers::SHIFT;
    let mixed = default_drum_rack().pads[0].gain;
    studio.edit_drum_rack(track, false, |rack| rack.pads[0].gain = 1.0);
    observe(&mut studio);
    frame(&ctx, &mut studio, vec![], none);
    let g = studio.step_ui.geometry;
    let pos = Pos2::new(g.origin.x - 132.0, g.cell_center(0, 0).y);
    let wheel = |delta, modifiers| Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: Vec2::new(0.0, delta),
        modifiers,
    };
    let key = |key, modifiers| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let gain = |studio: &Studio| {
        studio
            .project
            .tracks
            .iter()
            .find(|t| t.id == track)
            .unwrap()
            .instrument
            .as_ref()
            .unwrap()
            .drum_rack
            .as_ref()
            .unwrap()
            .pads[0]
            .gain
    };
    let expect = |studio: &Studio, value: f32| {
        assert!(
            (gain(studio) - value).abs() < 0.001,
            "expected {value}, got {}",
            gain(studio)
        )
    };
    expect(&studio, 1.0);
    frame(&ctx, &mut studio, vec![Event::PointerMoved(pos)], none);
    frame(&ctx, &mut studio, vec![wheel(-1.0, none)], none);
    expect(&studio, 0.98);
    observe(&mut studio);
    studio
        .history
        .undo(&mut studio.project, EditorSelection::default());
    expect(&studio, 1.0);
    frame(&ctx, &mut studio, vec![wheel(-1.0, shift)], shift);
    expect(&studio, 0.99);
    click(&ctx, &mut studio, pos, none);
    frame(
        &ctx,
        &mut studio,
        vec![key(egui::Key::ArrowLeft, none)],
        none,
    );
    expect(&studio, 0.94);
    frame(
        &ctx,
        &mut studio,
        vec![key(egui::Key::ArrowRight, shift)],
        shift,
    );
    expect(&studio, 0.95);
    frame(
        &ctx,
        &mut studio,
        vec![key(egui::Key::PageDown, none)],
        none,
    );
    expect(&studio, 0.85);
    frame(&ctx, &mut studio, vec![key(egui::Key::End, none)], none);
    expect(&studio, 1.0);
    frame(&ctx, &mut studio, vec![key(egui::Key::Home, none)], none);
    expect(&studio, 0.0);
    for _ in 0..24 {
        frame(&ctx, &mut studio, vec![], none);
    }
    click(&ctx, &mut studio, pos, none);
    click(&ctx, &mut studio, pos, none);
    expect(&studio, mixed);
    studio.edit_drum_rack(track, false, |rack| rack.pads[0].gain = 1.50);
    frame(
        &ctx,
        &mut studio,
        vec![key(egui::Key::ArrowRight, none)],
        none,
    );
    expect(&studio, 1.55);
    frame(
        &ctx,
        &mut studio,
        vec![key(egui::Key::ArrowDown, none)],
        none,
    );
    expect(&studio, 1.50);
}

#[test]
fn step_row_volume_wheel_stops_at_its_bounds_and_survives_reopen() {
    let (mut studio, ctx, track, _) = drum_studio();
    let none = egui::Modifiers::NONE;
    frame(&ctx, &mut studio, vec![], none);
    let g = studio.step_ui.geometry;
    let pos = Pos2::new(g.origin.x - 132.0, g.cell_center(0, 0).y);
    let wheel = |delta| Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: Vec2::new(0.0, delta),
        modifiers: none,
    };
    let gain = |project: &daw_core::Project| {
        let found = project.tracks.iter().find(|t| t.id == track).unwrap();
        let rack = found.instrument.as_ref().unwrap().drum_rack.as_ref();
        rack.unwrap().pads[0].gain
    };
    frame(&ctx, &mut studio, vec![Event::PointerMoved(pos)], none);
    for (notches, bound) in [(-1000.0, 0.0), (1000.0, 2.0)] {
        frame(&ctx, &mut studio, vec![wheel(notches)], none);
        assert_eq!(gain(&studio.project), bound);
        let bytes = daw_core::project_to_json(&studio.project, true).unwrap();
        let loaded = daw_core::load_project_bytes(&bytes).unwrap();
        assert_eq!(gain(&loaded.project), bound);
    }
}

/// The pad at the bottom of a grid that shows all 16: the second snare.
const LAST_ROW: usize = 4;

#[test]
fn step_detail_scrolls_lower_pads_and_velocity_into_normal_and_short_panels() {
    for height in [420.0, 250.0] {
        let (mut studio, ctx, _, _) = drum_studio();
        studio.detail_height = height;
        studio.detail = Detail::Clip;
        let draw = |studio: &mut Studio, events| {
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                    events,
                    ..Default::default()
                },
                |ctx| studio.detail_panel(ctx),
            );
        };
        draw(&mut studio, vec![]);
        let before = studio.step_ui.geometry.vel_top;
        let point = studio.step_ui.geometry.cell_center(0, 1);
        draw(&mut studio, vec![Event::PointerMoved(point)]);
        for _ in 0..7 {
            draw(
                &mut studio,
                vec![Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, -180.0),
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        draw(&mut studio, vec![]);
        let after = studio.step_ui.geometry;
        assert!(
            after.vel_top < before,
            "rows must scroll at {height} px: velocity {before} → {}, point {point:?}, panel {:?}",
            after.vel_top,
            studio.detail_rect
        );
        assert!(
            after.vel_top + STEP_VEL_H <= studio.detail_rect.bottom() + 1.0,
            "velocity lane must be fully reachable at {height} px"
        );
        assert!(
            after.cell_center(LAST_ROW, 0).y > studio.detail_rect.top(),
            "last pad remains in reach at {height} px"
        );
    }
}

#[test]
fn step_drag_skips_clipped_rows_after_scrolling_and_finishes_on_hidden_release() {
    let (mut studio, ctx, _, clip) = drum_studio();
    let none = egui::Modifiers::NONE;
    studio.detail_height = 250.0;
    studio.select_detail_tab(Detail::DrumSequencer, false);
    let draw = |studio: &mut Studio, events| {
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                events,
                ..Default::default()
            },
            |ctx| studio.detail_panel(ctx),
        );
    };

    draw(&mut studio, vec![]);
    let point = studio.step_ui.geometry.cell_center(0, 1);
    draw(&mut studio, vec![Event::PointerMoved(point)]);
    for _ in 0..7 {
        draw(
            &mut studio,
            vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -180.0),
                modifiers: none,
            }],
        );
    }
    draw(&mut studio, vec![]);
    let g = studio.step_ui.geometry;
    let start = g.cell_center(LAST_ROW, 0);
    let end = g.cell_center(LAST_ROW, 3);
    let hidden = g.cell_center(0, 4);
    assert!(studio.detail_rect.contains(start));
    assert!(hidden.y < studio.detail_rect.top());

    let undo_before = studio.history.undo_len();
    draw(
        &mut studio,
        vec![Event::PointerMoved(start), button(start, true, none)],
    );
    assert!(studio.step_ui.paint.is_some());
    draw(&mut studio, vec![Event::PointerMoved(hidden)]);
    draw(&mut studio, vec![Event::PointerMoved(end)]);
    draw(&mut studio, vec![button(hidden, false, none)]);
    assert!(studio.step_ui.paint.is_none());
    let painted = notes(&studio, clip);
    assert!(
        painted.iter().all(|note| note.pitch == 40),
        "no edits to the hidden pad"
    );
    assert_eq!(
        painted
            .iter()
            .map(|note| note.start.ticks())
            .collect::<Vec<_>>(),
        [0, g.step_ticks, 2 * g.step_ticks, 3 * g.step_ticks],
    );

    studio.select_detail_tab(Detail::Clip, false);
    draw(&mut studio, vec![]);
    studio.select_detail_tab(Detail::DrumSequencer, false);
    draw(&mut studio, vec![]);
    assert!(studio.step_ui.paint.is_none());
    assert_eq!(notes(&studio, clip), painted);
    observe(&mut studio); // The detail-panel harness does not run App::update.
    assert_eq!(studio.history.undo_len(), undo_before + 1);
    studio
        .history
        .undo(&mut studio.project, EditorSelection::default());
    assert!(notes(&studio, clip).is_empty());
}

#[test]
fn arrangement_step_playhead_follows_external_clock_instead_of_saved_bpm() {
    let (mut studio, _, track, clip) = drum_studio();
    studio.playing = true;
    studio.playback_view = View::Arrangement;
    studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    studio.adopt_followed_map(daw_core::TempoMap::new(Tempo::from_bpm(60.0).unwrap()));
    studio.playhead_frame = 48_000;
    let clip = studio
        .project
        .tracks
        .iter()
        .find(|candidate| candidate.id == track)
        .unwrap()
        .clips
        .iter()
        .find(|candidate| candidate.id == clip)
        .unwrap();
    assert_eq!(studio.step_playhead_tick(clip), Some(PPQ));
}

#[test]
fn batched_step_events_preserve_press_intent_through_the_edge_and_focus_loss() {
    let (mut studio, ctx, _, clip) = drum_studio();
    let none = egui::Modifiers::NONE;
    frame(&ctx, &mut studio, vec![], none);
    let g = studio.step_ui.geometry;
    let start = g.cell_center(0, 0);
    let next = g.cell_center(0, 1);
    frame(
        &ctx,
        &mut studio,
        vec![button(next, true, none), button(next, false, none)],
        none,
    );
    assert_eq!(notes(&studio, clip).len(), 1, "same-frame click toggles");
    let outside = g.cell_center(0, g.steps - 1) + Vec2::new(g.cell_w * 2.0, 0.0);
    frame(
        &ctx,
        &mut studio,
        vec![
            Event::PointerMoved(start),
            button(start, true, none),
            Event::PointerMoved(next),
            Event::PointerMoved(outside),
            button(outside, false, none),
        ],
        none,
    );
    let result = notes(&studio, clip);
    assert_eq!(
        result.len(),
        g.steps,
        "empty origin paints through the visible edge"
    );
    assert!(studio.step_ui.paint.is_none());
    frame(
        &ctx,
        &mut studio,
        vec![
            Event::PointerMoved(start),
            button(start, true, none),
            Event::WindowFocused(false),
            Event::PointerMoved(next),
        ],
        none,
    );
    assert!(studio.step_ui.paint.is_none());
    assert_eq!(notes(&studio, clip).len(), g.steps - 1);
}

#[test]
fn cancel_or_losing_the_pointer_ends_the_paint_stroke() {
    let (mut studio, ctx, _, clip) = drum_studio();
    studio.drum_ui.bank = DrumBank::D;
    let pitch = DrumBank::D.note(0).unwrap();
    let other = DrumBank::A.note(0).unwrap();
    let step = StepDivision::Sixteenth.ticks();
    assert!(studio.step_edit(clip, pitch, 0, step, StepOp::Set(60)));
    studio.set_step_performance(
        clip,
        pitch,
        0,
        daw_core::StepPerformance {
            probability: 42,
            offset_ticks: 7,
            ..Default::default()
        },
    );
    assert!(studio.step_edit(clip, other, 2 * step, step, StepOp::Set(90)));
    observe(&mut studio);
    let before = notes(&studio, clip);
    let none = egui::Modifiers::NONE;
    frame(&ctx, &mut studio, vec![], none);
    let geometry = studio.step_ui.geometry;
    let start = geometry.cell_center(0, 2);
    frame(
        &ctx,
        &mut studio,
        vec![Event::PointerMoved(start), button(start, true, none)],
        none,
    );
    frame(
        &ctx,
        &mut studio,
        vec![Event::PointerMoved(geometry.cell_center(0, 5))],
        none,
    );
    assert!(studio.step_ui.paint.is_some());
    // Escape ends the stroke even though the button stays down.
    let escape = Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: none,
    };
    frame(&ctx, &mut studio, vec![escape], none);
    assert!(studio.step_ui.paint.is_none(), "Escape ends the stroke");
    let after_cancel = notes(&studio, clip);
    frame(
        &ctx,
        &mut studio,
        vec![Event::PointerMoved(geometry.cell_center(0, 8))],
        none,
    );
    assert_eq!(
        notes(&studio, clip),
        after_cancel,
        "no painting after cancel"
    );
    frame(
        &ctx,
        &mut studio,
        vec![button(geometry.cell_center(0, 8), false, none)],
        none,
    );
    // The whole cancelled stroke is one undo step.
    studio
        .history
        .undo(&mut studio.project, EditorSelection::default());
    assert_eq!(notes(&studio, clip), before);
    // Losing the pointer (it leaves the window) also ends the stroke.
    frame(
        &ctx,
        &mut studio,
        vec![Event::PointerMoved(start), button(start, true, none)],
        none,
    );
    assert!(studio.step_ui.paint.is_some());
    frame(&ctx, &mut studio, vec![Event::PointerGone], none);
    assert!(
        studio.step_ui.paint.is_none(),
        "pointer loss ends the stroke"
    );
}

#[test]
fn seeded_steps_save_reopen_and_match_playback_export() {
    let (mut studio, ctx, track, clip_id) = drum_studio();
    studio.project.metronome_enabled = false;
    studio.drum_ui.bank = DrumBank::D;
    let pitch = DrumBank::D.note(0).unwrap();
    studio.edit_drum_rack(track, true, |rack| {
        rack.pad_mut(DrumBank::D, 0).unwrap().sample = rack.pads[0].sample.clone();
    });
    let step = StepDivision::Sixteenth.ticks();
    for other in &mut studio.project.tracks {
        other.clips.retain(|clip| clip.id == clip_id);
    }
    let mut authored = Vec::new();
    for index in 0..16 {
        let at = index * step;
        assert!(studio.step_edit(clip_id, pitch, at, step, StepOp::Set(110)));
        let performance = daw_core::StepPerformance {
            probability: match index {
                0 | 1 => 100,
                15 => 0,
                _ => 70,
            },
            offset_ticks: if index % 2 == 0 { 30 } else { -30 },
            ..Default::default()
        };
        studio.set_step_performance(clip_id, pitch, at, performance);
        authored.push((at, performance));
    }
    frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
    let point = studio.step_ui.geometry.cell_center(0, 1);
    for pressed in [true, false] {
        frame(
            &ctx,
            &mut studio,
            vec![
                Event::PointerMoved(point),
                Event::PointerButton {
                    pos: point,
                    button: PointerButton::Secondary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            egui::Modifiers::NONE,
        );
    }
    assert_eq!(
        studio.step_ui.performance_cell,
        Some((clip_id, pitch, step))
    );
    assert_eq!(
        notes(&studio, clip_id)
            .iter()
            .map(|n| (n.start.ticks(), n.step))
            .collect::<Vec<_>>(),
        authored
    );

    let repeat_pitch = DrumBank::D.note(1).unwrap();
    studio.edit_drum_rack(track, true, |rack| {
        rack.pad_mut(DrumBank::D, 1).unwrap().sample = rack.pads[1].sample.clone();
    });
    let repeat_start = 4 * step;
    assert!(studio.step_edit(clip_id, repeat_pitch, repeat_start, step, StepOp::Set(96)));
    assert!(studio.repeat_step_hit(clip_id, repeat_pitch, repeat_start, step, 3));
    let repeat_frames = |studio: &Studio| {
        studio.compiled_arrangement_schedule().events().iter()
            .filter_map(|(frame, command)| matches!(command, daw_engine::ArrangementAction::Command(EngineCommand::NoteOn { note, .. }) if *note == repeat_pitch)
                .then_some(*frame))
            .collect::<Vec<_>>()
    };
    let repeat_before = repeat_frames(&studio);
    assert_eq!(
        repeat_before,
        (0..3)
            .map(|part| studio.tick_to_frame(repeat_start + step * part / 3))
            .collect::<Vec<_>>()
    );

    let hits = |studio: &Studio| {
        studio.compiled_arrangement_schedule().events().iter()
            .filter_map(|(frame, command)| matches!(command, daw_engine::ArrangementAction::Command(EngineCommand::NoteOn { note, .. }) if *note == pitch)
                .then_some(*frame))
            .collect::<Vec<_>>()
    };
    let before_hits = hits(&studio);
    assert_eq!(
        &before_hits[..2],
        &[studio.tick_to_frame(30), studio.tick_to_frame(step - 30)]
    );
    assert!(
        (3..15).contains(&before_hits.len()),
        "70% steps produce both hits and rests: {before_hits:?}"
    );
    assert!(
        before_hits
            .iter()
            .all(|&frame| frame < studio.tick_to_frame(15 * step - 30))
    );

    let export = |studio: &mut Studio, schedule: &ArrangementSchedule| {
        let mut pcm = Vec::new();
        let frames = studio.tick_to_frame(16 * step);
        stream_export(
            studio.compiled_plugin_export_graph().unwrap(),
            schedule,
            0,
            frames,
            false,
            |block| {
                pcm.extend(block.iter().map(|sample| sample.to_bits()));
                Ok(())
            },
        )
        .unwrap();
        pcm
    };
    let schedule = studio.compiled_arrangement_schedule();
    let before = export(&mut studio, &schedule);
    assert!(
        before
            .iter()
            .any(|&sample| f32::from_bits(sample).abs() > 0.05)
    );
    let saved = daw_core::project_to_json(&studio.project, false).unwrap();
    let mut reopened = Studio::with_sample_rate(48_000);
    reopened.view = View::Arrangement;
    reopened.project = daw_core::load_project_bytes(&saved).unwrap().project;
    reopened.set_step_division(StepDivision::Eighth);
    assert_eq!(
        hits(&reopened),
        before_hits,
        "view grid does not retime the song"
    );
    assert_eq!(repeat_frames(&reopened), repeat_before);
    let schedule = reopened.compiled_arrangement_schedule();
    assert_eq!(export(&mut reopened, &schedule), before);

    let mut graph = reopened.compiled_graph_with_live(true).unwrap();
    graph.set_sequencer(ArrangementSequencer::new(&schedule));
    let (mut controller, mut engine) = daw_engine::create_engine(graph);
    controller.seek_arrangement(0, 1).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut pcm = [0.0; 256];
    for (index, expected) in before.chunks(pcm.len()).enumerate() {
        if index == 20 || index == 45 {
            let (numerator, denominator) = if index == 20 { (7, 8) } else { (6, 8) };
            assert!(reopened.set_time_signature(numerator, denominator));
            controller
                .schedule_session_scene(reopened.meter_clock_update().unwrap())
                .unwrap();
        }
        engine.process_interleaved(&mut pcm[..expected.len()], 2);
        assert!(
            pcm.iter()
                .zip(expected)
                .all(|(sample, &bits)| sample.to_bits() == bits),
            "playback diverged from export in block {index}"
        );
    }
    assert_eq!(hits(&reopened), before_hits);
}

#[test]
fn step_edit_reaches_the_compiled_schedule() {
    let (mut studio, ctx, track_id, _) = drum_studio();
    let none = egui::Modifiers::NONE;
    frame(&ctx, &mut studio, vec![], none);
    let g = studio.step_ui.geometry;
    let node = Studio::track_midi_node(track_id).unwrap();
    let has_snare_at = |studio: &Studio, step: i64| {
        let frame_at = studio
            .project
            .tempo_map
            .sample_frame_at(MusicalTime::from_ticks(step * PPQ / 4), studio.sample_rate)
            .unwrap();
        studio.compiled_arrangement_schedule().events().iter().any(|(at, command)| *at == frame_at
                && matches!(command.engine_command(), Some(EngineCommand::NoteOn { node: n, note: 38, .. }) if n == node))
    };
    assert!(!has_snare_at(&studio, 4));
    click(&ctx, &mut studio, g.cell_center(2, 4), none);
    assert!(
        has_snare_at(&studio, 4),
        "the new step is in the compiled schedule"
    );
    // While playing, the edit goes through the piano roll's live path
    // and the running schedule carries the note.
    studio.start_playback();
    if studio.driver.is_none() {
        assert!(
            std::env::var_os("RUSTIE_REQUIRE_AUDIO").is_none(),
            "{:?}",
            studio.error
        );
        return;
    }
    click(&ctx, &mut studio, g.cell_center(2, 12), none);
    assert!(studio.playing, "a step edit never stops the transport");
    let frame_at = studio
        .project
        .tempo_map
        .sample_frame_at(MusicalTime::from_ticks(12 * PPQ / 4), studio.sample_rate)
        .unwrap();
    assert!(
        studio
            .schedule
            .events()
            .iter()
            .any(|(at, command)| *at == frame_at
                && matches!(
                    command.engine_command(),
                    Some(EngineCommand::NoteOn { note: 38, .. })
                ))
    );
}

/// The backend may deliver two complete clicks in one UI frame.
fn two_step_clicks_in_one_frame(
    ctx: &egui::Context,
    studio: &mut Studio,
    first: Pos2,
    second: Pos2,
) {
    let none = egui::Modifiers::NONE;
    frame(
        ctx,
        studio,
        vec![
            Event::PointerMoved(first),
            button(first, true, none),
            button(first, false, none),
            Event::PointerMoved(second),
            button(second, true, none),
            button(second, false, none),
        ],
        none,
    );
}

fn check_batched_double_click(initially_occupied: bool) {
    let (mut studio, ctx, _, clip) = drum_studio();
    let none = egui::Modifiers::NONE;
    let pitch = DrumBank::A.note(0).unwrap();
    let step = StepDivision::Sixteenth.ticks();
    if initially_occupied {
        assert!(studio.step_edit(clip, pitch, 0, step, StepOp::Set(STEP_VELOCITY)));
    }
    studio.history = ProjectHistory::new(&studio.project);
    frame(&ctx, &mut studio, vec![], none);
    let pos = studio.step_ui.geometry.cell_center(0, 0);
    let original = notes(&studio, clip);
    two_step_clicks_in_one_frame(&ctx, &mut studio, pos, pos);
    observe(&mut studio);
    assert_eq!(
        notes(&studio, clip),
        original,
        "twice toggles back (initially occupied: {initially_occupied})"
    );
    assert_eq!(
        studio.history.undo_len(),
        2,
        "two completed strokes, not one net-zero frame"
    );
    let selection = EditorSelection::default();
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(notes(&studio, clip).is_empty(), initially_occupied);
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(notes(&studio, clip), original);
    studio.history.redo(&mut studio.project, selection.clone());
    assert_eq!(notes(&studio, clip).is_empty(), initially_occupied);
    studio.history.redo(&mut studio.project, selection);
    assert_eq!(notes(&studio, clip), original);
}

#[test]
fn batched_double_click_toggles_empty_step_twice() {
    check_batched_double_click(false);
}

#[test]
fn batched_double_click_toggles_occupied_step_twice() {
    check_batched_double_click(true);
}

#[test]
fn batched_distinct_step_clicks_each_have_an_undo_boundary() {
    let (mut studio, ctx, _, clip) = drum_studio();
    let none = egui::Modifiers::NONE;
    studio.history = ProjectHistory::new(&studio.project);
    frame(&ctx, &mut studio, vec![], none);
    let geometry = studio.step_ui.geometry;
    two_step_clicks_in_one_frame(
        &ctx,
        &mut studio,
        geometry.cell_center(0, 0),
        geometry.cell_center(0, 1),
    );
    observe(&mut studio);
    assert_eq!(notes(&studio, clip).len(), 2);
    assert_eq!(
        studio.history.undo_len(),
        2,
        "one entry for each press/release"
    );
    let selection = EditorSelection::default();
    studio.history.undo(&mut studio.project, selection.clone());
    let remaining = notes(&studio, clip);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].start, MusicalTime::ZERO);
    studio.history.undo(&mut studio.project, selection.clone());
    assert!(notes(&studio, clip).is_empty());
    studio.history.redo(&mut studio.project, selection.clone());
    assert_eq!(notes(&studio, clip), remaining);
    studio.history.redo(&mut studio.project, selection);
    assert_eq!(notes(&studio, clip).len(), 2);
}

fn check_batched_step_clicks_keep_independent_gesture_open(tap: bool) {
    let (mut studio, ctx, track, clip) = drum_studio();
    let none = egui::Modifiers::NONE;
    let original = studio.project.clone();
    studio.history = ProjectHistory::new(&original);
    frame(&ctx, &mut studio, vec![], none);
    if tap {
        // Future-dated taps keep the real burst alive on a busy runner.
        let now = Instant::now() + Duration::from_secs(3600);
        studio.tap_tempo(now - Duration::from_millis(600));
        assert!(studio.tap_tempo(now));
        assert!(studio.tap.burst_active(Instant::now()));
    } else {
        // Model a pending text edit on the same track, as the full
        // frame history observer does while keyboard focus is held.
        studio
            .project
            .track_mut(track)
            .unwrap()
            .name
            .push_str(" editing");
    }
    let selection = EditorSelection::default();
    studio
        .history
        .observe(&mut studio.project, selection.clone(), true);
    assert!(studio.history.pending.is_some());
    let unrelated = studio.project.clone();
    let geometry = studio.step_ui.geometry;
    two_step_clicks_in_one_frame(
        &ctx,
        &mut studio,
        geometry.cell_center(0, 0),
        geometry.cell_center(0, 1),
    );
    studio
        .history
        .observe(&mut studio.project, selection.clone(), true);
    assert!(
        studio.history.pending.is_some(),
        "STEP must not finalize the other gesture"
    );
    assert_eq!(
        studio.history.undo_len(),
        2,
        "only the two STEP strokes are committed while TAP/text is active"
    );
    assert_eq!(notes(&studio, clip).len(), 2);
    assert_eq!(studio.project.tempo_map, unrelated.tempo_map);
    assert_eq!(
        studio.project.track_mut(track).unwrap().name,
        unrelated
            .tracks
            .iter()
            .find(|t| t.id == track)
            .unwrap()
            .name
    );
    studio.tap.taps.clear();
    observe(&mut studio);
    assert_eq!(
        studio.history.undo_len(),
        3,
        "ending the other gesture adds its own entry"
    );
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(studio.project.tempo_map, original.tempo_map);
    assert_eq!(
        studio.project.track_mut(track).unwrap().name,
        original.tracks.iter().find(|t| t.id == track).unwrap().name
    );
    assert_eq!(
        notes(&studio, clip).len(),
        2,
        "Undo TAP/text keeps completed STEP notes"
    );
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(notes(&studio, clip).len(), 1);
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(studio.project, original);
    studio.history.redo(&mut studio.project, selection.clone());
    assert_eq!(notes(&studio, clip).len(), 1);
    studio.history.redo(&mut studio.project, selection.clone());
    assert_eq!(notes(&studio, clip).len(), 2);
    studio.history.redo(&mut studio.project, selection);
    assert_eq!(studio.project.tempo_map, unrelated.tempo_map);
    assert_eq!(
        studio.project.track_mut(track).unwrap().name,
        unrelated
            .tracks
            .iter()
            .find(|t| t.id == track)
            .unwrap()
            .name
    );
    assert_eq!(notes(&studio, clip).len(), 2);
}

#[test]
fn batched_step_clicks_keep_tap_gesture_open() {
    check_batched_step_clicks_keep_independent_gesture_open(true);
}

#[test]
fn batched_step_clicks_keep_text_gesture_open() {
    check_batched_step_clicks_keep_independent_gesture_open(false);
}

fn click_velocity_96(ctx: &egui::Context, studio: &mut Studio) {
    let geometry = studio.step_ui.geometry;
    let top = geometry.vel_top + 3.0;
    let bottom = geometry.vel_top + STEP_VEL_H - 3.0;
    let pos = Pos2::new(
        geometry.cell_center(0, 0).x,
        bottom - (bottom - top) * 96.0 / 127.0,
    );
    click(ctx, studio, pos, egui::Modifiers::NONE);
}

#[test]
fn unknown_note_predecessor_blocks_step_until_the_pending_edit_finishes() {
    let (mut studio, ctx, _, clip) = drum_studio();
    let pitch = DrumBank::A.note(0).unwrap();
    let step = StepDivision::Sixteenth.ticks();
    assert!(studio.step_edit(clip, pitch, 0, step, StepOp::Set(60)));
    let prior = notes(&studio, clip);
    frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
    let cell = studio.step_ui.geometry.cell_center(0, 1);
    click(&ctx, &mut studio, cell, egui::Modifiers::NONE);
    assert_eq!(notes(&studio, clip), prior);
    assert!(
        studio
            .error
            .as_deref()
            .unwrap()
            .contains("finish the current")
    );

    observe(&mut studio);
    click(&ctx, &mut studio, cell, egui::Modifiers::NONE);
    assert_eq!(notes(&studio, clip).len(), 2);
}

#[test]
fn batched_step_clicks_finish_pending_same_clip_note_edit() {
    let (mut studio, ctx, _, clip) = drum_studio();
    let none = egui::Modifiers::NONE;
    let pitch = DrumBank::A.note(0).unwrap();
    let step = StepDivision::Sixteenth.ticks();
    assert!(studio.step_edit(clip, pitch, 0, step, StepOp::Set(60)));
    let original = studio.project.clone();
    studio.history = ProjectHistory::new(&original);
    frame(&ctx, &mut studio, vec![], none);
    // Complete a velocity stroke before delivering two complete grid clicks.
    click_velocity_96(&ctx, &mut studio);
    let selection = EditorSelection::default();
    let prior = notes(&studio, clip);
    assert_eq!(prior.len(), 1);
    assert_eq!(prior[0].velocity, 96);
    let geometry = studio.step_ui.geometry;
    two_step_clicks_in_one_frame(
        &ctx,
        &mut studio,
        geometry.cell_center(0, 1),
        geometry.cell_center(0, 2),
    );
    studio
        .history
        .observe(&mut studio.project, selection.clone(), true);
    let final_notes = notes(&studio, clip);
    assert_eq!(final_notes.len(), 3);
    assert!(
        final_notes.contains(&prior[0]),
        "pending note edit survives"
    );
    for tick in [step, 2 * step] {
        assert!(
            final_notes
                .iter()
                .any(|note| { note.start.ticks() == tick && note.velocity == STEP_VELOCITY })
        );
    }
    assert!(studio.history.pending.is_some());
    assert_eq!(studio.history.undo_len(), 3, "velocity and two strokes");
    let final_project = studio.project.clone();
    observe(&mut studio);
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(notes(&studio, clip).len(), 2);
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(notes(&studio, clip), prior);
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(studio.project, original);
    for _ in 0..3 {
        studio.history.redo(&mut studio.project, selection.clone());
    }
    assert_eq!(studio.project, final_project);
}

#[test]
fn switching_to_steps_finishes_piano_velocity_preview_as_one_undo() {
    let (mut studio, ctx, _, clip) = drum_studio();
    let pitch = DrumBank::A.note(0).unwrap();
    let step = StepDivision::Sixteenth.ticks();
    assert!(studio.step_edit(clip, pitch, 0, step, StepOp::Set(60)));
    let original = studio.project.clone();
    studio.history = ProjectHistory::new(&original);
    frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
    studio.detail = Detail::Clip;
    studio.step_ui.editor_choice = Some((clip, false));
    studio.piano_lanes.set_gesture(
        clip,
        LaneGesture::Paint {
            last: Pos2::ZERO,
            preview: BTreeMap::from([(PianoNoteId { clip, index: 0 }, 96)]),
        },
    );
    studio.select_detail_tab(Detail::DrumSequencer, false);
    assert_eq!(notes(&studio, clip)[0].velocity, 96);
    assert!(studio.piano_lanes.gesture().is_none());
    assert_eq!(studio.history.undo_len(), 1);
    let selection = EditorSelection::default();
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(studio.project, original);
    studio.history.redo(&mut studio.project, selection);
    assert_eq!(notes(&studio, clip)[0].velocity, 96);
}

#[test]
fn step_click_finishes_piano_velocity_preview_before_changing_notes() {
    let (mut studio, ctx, _, clip) = drum_studio();
    let none = egui::Modifiers::NONE;
    let pitch = DrumBank::A.note(0).unwrap();
    let step = StepDivision::Sixteenth.ticks();
    assert!(studio.step_edit(clip, pitch, 0, step, StepOp::Set(60)));
    let original = studio.project.clone();
    studio.history = ProjectHistory::new(&original);
    frame(&ctx, &mut studio, vec![], none);
    studio.piano_lanes.set_gesture(
        clip,
        LaneGesture::Paint {
            last: Pos2::ZERO,
            preview: BTreeMap::from([(PianoNoteId { clip, index: 0 }, 96)]),
        },
    );
    let pos = studio.step_ui.geometry.cell_center(0, 1);
    two_step_clicks_in_one_frame(&ctx, &mut studio, pos, pos);
    observe(&mut studio);
    assert_eq!(notes(&studio, clip)[0].velocity, 96);
    assert_eq!(studio.history.undo_len(), 3);
    let selection = EditorSelection::default();
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(notes(&studio, clip).len(), 2);
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(notes(&studio, clip).len(), 1);
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(studio.project, original);
    for _ in 0..3 {
        studio.history.redo(&mut studio.project, selection.clone());
    }
    assert_eq!(notes(&studio, clip)[0].velocity, 96);
}

#[test]
fn same_clip_pending_velocity_and_batched_toggle_have_separate_history() {
    let (mut studio, ctx, track, clip) = drum_studio();
    let none = egui::Modifiers::NONE;
    let pitch = DrumBank::A.note(0).unwrap();
    let step = StepDivision::Sixteenth.ticks();
    assert!(studio.step_edit(clip, pitch, 0, step, StepOp::Set(60)));
    let original = studio.project.clone();
    studio.history = ProjectHistory::new(&original);
    frame(&ctx, &mut studio, vec![], none);
    studio
        .project
        .track_mut(track)
        .unwrap()
        .name
        .push_str(" editing");
    click_velocity_96(&ctx, &mut studio);
    let selection = EditorSelection::default();
    studio
        .history
        .observe(&mut studio.project, selection.clone(), true);
    let pos = studio.step_ui.geometry.cell_center(0, 1);
    two_step_clicks_in_one_frame(&ctx, &mut studio, pos, pos);
    studio
        .history
        .observe(&mut studio.project, selection.clone(), true);
    assert_eq!(studio.history.undo_len(), 3);
    assert!(studio.history.pending.is_some());
    let after_clicks = notes(&studio, clip);
    assert_eq!(after_clicks.len(), 1);
    assert_eq!(after_clicks[0].velocity, 96);
    observe(&mut studio);
    assert_eq!(studio.history.undo_len(), 4);
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(
        studio.project.track_mut(track).unwrap().name,
        original
            .tracks
            .iter()
            .find(|item| item.id == track)
            .unwrap()
            .name
    );
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(notes(&studio, clip).len(), 2);
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(notes(&studio, clip), after_clicks);
    studio.history.undo(&mut studio.project, selection.clone());
    assert_eq!(studio.project, original);
    for _ in 0..4 {
        studio.history.redo(&mut studio.project, selection.clone());
    }
    assert_eq!(notes(&studio, clip), after_clicks);
    assert!(
        studio
            .project
            .track_mut(track)
            .unwrap()
            .name
            .ends_with(" editing")
    );
}

/// The step grid has no highlighted step. Delete and Backspace change
/// nothing there, neither the notes nor the clip, and say how a step goes.
#[test]
fn delete_in_the_step_grid_changes_nothing_and_says_how_a_step_goes() {
    let (mut studio, ctx, _track, clip) = drum_studio();
    assert!(studio.step_edit(clip, 36, 0, 240, StepOp::Set(100)));
    studio.detail = Detail::DrumSequencer;
    studio.edit_focus = EditFocus::Clips;
    studio.piano_note_owned = true;
    studio.piano_keyboard_focus = true;
    let before = studio.project.clone();
    for key in [egui::Key::Delete, egui::Key::Backspace] {
        studio.status.clear();
        let tap = [true, false].map(|pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let input = RawInput {
            events: tap.into(),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| studio.editor_shortcuts(ctx));
        assert!(studio.project == before, "{key:?}");
        assert_eq!(studio.status, "click a step to remove it.", "{key:?}");
    }
}

/// Shift+Up tapped within one slow frame: Shift is up again at its end.
#[test]
fn a_volume_key_uses_the_shift_it_was_pressed_with() {
    let ctx = eg_test_context();
    let mut gain = 0.5;
    let mut frame = |events: Vec<Event>, focus: bool| {
        let input = RawInput {
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let id = ui.next_auto_id();
                step_pad_gain_knob(ui, "kick", &mut gain, || 1.0, 20.0);
                if focus {
                    ui.memory_mut(|memory| memory.request_focus(id));
                }
            });
        });
        gain
    };
    frame(vec![], true);
    frame(vec![], false);
    let tap = |modifiers| {
        [true, false].map(|pressed| Event::Key {
            key: egui::Key::ArrowUp,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        })
    };
    let fine = frame(tap(egui::Modifiers::SHIFT).into(), false);
    assert!((fine - 0.51).abs() < 1e-4, "{fine}");
    let coarse = frame(tap(egui::Modifiers::NONE).into(), false);
    assert!((coarse - 0.56).abs() < 1e-4, "{coarse}");
}
