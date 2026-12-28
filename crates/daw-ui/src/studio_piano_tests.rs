// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn library_drag_onto_a_session_track_header_inserts_the_device() {
    use egui::{Event, PointerButton, RawInput};
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = Studio::with_sample_rate(44_100);
    studio.view = View::Session;
    let target = studio.project.tracks[0].id;
    let name = studio.project.tracks[0].name.clone();
    let label = if name.chars().count() > 17 {
        format!("{}…", name.chars().take(16).collect::<String>())
    } else {
        name
    };
    let frame = |studio: &mut Studio, events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.studio_session(ui));
            },
        )
    };
    let initial = frame(&mut studio, vec![]);
    let title_pos = initial
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == label => Some(text.pos),
            _ => None,
        })
        .expect("Session track header is visible");
    let target_pos = title_pos + Vec2::new(4.0, 4.0);
    let start = Pos2::new(2.0, 2.0);
    frame(
        &mut studio,
        vec![
            Event::PointerMoved(start),
            Event::PointerButton {
                pos: start,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
        ],
    );
    egui::DragAndDrop::set_payload(&ctx, LibraryItem::Effect(BuiltinEffectKind::Eq3));
    frame(&mut studio, vec![Event::PointerMoved(target_pos)]);
    frame(
        &mut studio,
        vec![Event::PointerButton {
            pos: target_pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        }],
    );
    let track = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == target)
        .unwrap();
    assert!(
        track
            .effects
            .iter()
            .any(|effect| effect.kind == BuiltinEffectKind::Eq3)
    );
}

#[test]
fn session_sample_drop_targets_empty_slot_and_never_replaces_one() {
    use egui::{Event, PointerButton, RawInput};
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = Studio::with_sample_rate(44_100);
    studio.view = View::Session;
    studio.add_audio_track();
    let track_id = studio.selected_track.unwrap();
    let label = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == track_id)
        .unwrap()
        .name
        .clone();
    let scene = studio.project.session.as_ref().unwrap().scenes[1];
    let path = std::env::temp_dir().join(format!("rusty-session-drop-{}.wav", std::process::id()));
    let mut wav = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for _ in 0..64 {
        wav.write_sample(100_i16).unwrap();
    }
    wav.finalize().unwrap();
    let frame = |studio: &mut Studio, events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.studio_session(ui));
            },
        )
    };
    let initial = frame(&mut studio, vec![]);
    let position = |label: &str| {
        initial
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == label => Some(text.pos),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{label} is visible"))
    };
    let target_pos = Pos2::new(position(&label).x + 4.0, position("SCENE 02").y + 10.0);
    let start = Pos2::new(2.0, 2.0);
    frame(
        &mut studio,
        vec![
            Event::PointerMoved(start),
            Event::PointerButton {
                pos: start,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
        ],
    );
    egui::DragAndDrop::set_payload(&ctx, LibraryItem::Sample(path.clone()));
    frame(&mut studio, vec![Event::PointerMoved(target_pos)]);
    frame(
        &mut studio,
        vec![Event::PointerButton {
            pos: target_pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        }],
    );
    let original = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == track_id)
        .unwrap()
        .session_slots
        .get(&scene)
        .cloned()
        .expect("audio lands in the chosen scene");
    frame(
        &mut studio,
        vec![
            Event::PointerMoved(start),
            Event::PointerButton {
                pos: start,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
        ],
    );
    egui::DragAndDrop::set_payload(&ctx, LibraryItem::Sample(path.clone()));
    let hover = frame(&mut studio, vec![Event::PointerMoved(target_pos)]);
    let outline = hover
        .shapes
        .iter()
        .rposition(|shape| {
            matches!(&shape.shape,
                egui::epaint::Shape::Rect(rect) if rect.rect.contains(target_pos)
                    && rect.stroke == Stroke::new(1.5_f32, EG_SMOKE)
            )
        })
        .expect("occupied slot shows a refused-drop outline");
    let fill = hover
        .shapes
        .iter()
        .rposition(|shape| {
            matches!(&shape.shape,
                egui::epaint::Shape::Rect(rect) if rect.rect.contains(target_pos)
                    && rect.fill == EG_CARBON
            )
        })
        .expect("occupied slot has an opaque fill");
    assert!(
        outline > fill,
        "drop outline must be painted over the occupied slot"
    );
    frame(
        &mut studio,
        vec![Event::PointerButton {
            pos: target_pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        }],
    );
    let track = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == track_id)
        .unwrap();
    assert_eq!(track.session_slots.get(&scene), Some(&original));
    assert!(studio.status.contains("empty session slot"));
    fs::remove_file(path).unwrap();
}
/// A two-track Session set with a clip in every scene, for the keyboard
/// and indicator tests.
fn launch_set(scenes: Vec<u64>) -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Session;
    studio.project = Project::new("Keys", Tempo::default());
    studio.project.session = Some(daw_core::session::Session {
        scenes,
        ..daw_core::session::Session::default()
    });
    for id in [7_u64, 8] {
        let mut track = Track::new(id, "Keys", TrackKind::Midi);
        for &scene in studio
            .project
            .session
            .as_ref()
            .unwrap()
            .scenes
            .clone()
            .iter()
        {
            track.session_slots.insert(
                scene,
                Clip {
                    id: 1_000 + id * 10 + scene,
                    start: MusicalTime::ZERO,
                    duration: MusicalTime::from_ticks(4 * PPQ),
                    kind: ClipKind::Midi(MidiClip::default()),
                    scale_override: None,
                    envelopes: Vec::new(),
                    session_capture: None,
                    take_id: None,
                    groove: None,
                    color: None,
                },
            );
        }
        studio.project.tracks.push(track);
    }
    studio.project.prepare_session().unwrap();
    studio
}

fn key_event(key: egui::Key, modifiers: egui::Modifiers, pressed: bool) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    }
}

#[test]
fn session_keyboard_selects_slots_and_launches_clips_and_scenes() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = launch_set(vec![1, 2, 3]);
    let plain = egui::Modifiers::default();
    let shift = egui::Modifiers {
        shift: true,
        ..egui::Modifiers::default()
    };
    // RawInput carries the held modifiers; the key event carries its own.
    let frame = |studio: &mut Studio, events: Vec<egui::Event>| {
        let modifiers = events
            .iter()
            .find_map(|event| match event {
                egui::Event::Key { modifiers, .. } => Some(*modifiers),
                _ => None,
            })
            .unwrap_or_default();
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                modifiers,
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.studio_session(ui));
            },
        )
    };
    frame(&mut studio, vec![]);
    assert_eq!(studio.session_slot, None, "no slot is focused at first");
    // From nothing, Right starts at the first track and Up stays on scene 1.
    frame(
        &mut studio,
        vec![key_event(egui::Key::ArrowUp, plain, true)],
    );
    assert_eq!(studio.session_slot, Some((7, 1)));
    frame(
        &mut studio,
        vec![key_event(egui::Key::ArrowRight, plain, true)],
    );
    assert_eq!(
        studio.session_slot,
        Some((8, 1)),
        "Right moves across tracks"
    );
    frame(
        &mut studio,
        vec![key_event(egui::Key::ArrowDown, plain, true)],
    );
    assert_eq!(studio.session_slot, Some((8, 2)), "Down moves down scenes");
    // A gate-mode clip plays only while Enter is held.
    {
        let layout = studio.project.session.as_mut().unwrap();
        let clip = studio.project.tracks[1].session_slots[&2].id;
        layout.launch_mut(clip).mode = LaunchMode::Gate;
    }
    frame(&mut studio, vec![key_event(egui::Key::Enter, plain, true)]);
    assert_eq!(studio.session_active.get(&8), Some(&1_082));
    assert_eq!(
        studio.session_gate,
        Some(8),
        "Gate holds while the key is down"
    );
    frame(&mut studio, vec![key_event(egui::Key::Enter, plain, false)]);
    assert_eq!(studio.session_gate, None, "release lets the gate go");
    studio.stop_playback();
    assert!(!studio.playing);
    // Shift+Enter launches the whole scene.
    frame(&mut studio, vec![key_event(egui::Key::Enter, shift, true)]);
    assert_eq!(studio.session_scene.map(|(scene, _)| scene), Some(2));
    assert_eq!(studio.session_active.get(&7), Some(&1_072));
    assert_eq!(studio.session_active.get(&8), Some(&1_082));
    // Number keys launch scenes 1-9 in Session focus.
    frame(&mut studio, vec![key_event(egui::Key::Num3, plain, true)]);
    assert_eq!(
        studio.session_scene.map(|(scene, _)| scene),
        Some(3),
        "number keys launch scenes 1-9"
    );
    // Remapping a note to the 3 key makes it a performance key: it must
    // not also launch scene 3 while computer MIDI keys are on.
    studio.computer_keyboard = true;
    studio.computer_keyboard_assign(0, egui::Key::Num3).unwrap();
    studio.session_scene = None;
    frame(&mut studio, vec![key_event(egui::Key::Num3, plain, true)]);
    assert_eq!(
        studio.session_scene, None,
        "a remapped note digit is not a scene launch"
    );
    studio.computer_keyboard = false;
    frame(&mut studio, vec![key_event(egui::Key::Num3, plain, true)]);
    assert_eq!(
        studio.session_scene.map(|(scene, _)| scene),
        Some(3),
        "digits launch scenes again when computer keys are off"
    );
}

#[test]
fn session_slot_shows_launch_mode_and_follow_indicators() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = launch_set(vec![1, 2]);
    let clip = studio.project.tracks[0].session_slots[&1].id;
    studio.session_slot = Some((7, 1));
    {
        let layout = studio.project.session.as_mut().unwrap();
        let launch = layout.launch_mut(clip);
        launch.mode = LaunchMode::Gate;
        launch.legato = true;
        launch.follow = Some(FollowAction::default());
    }
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.studio_session(ui));
        },
    );
    let labels: Vec<String> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect();
    assert!(
        labels
            .iter()
            .any(|label| label.contains("GATE") && label.contains("F")),
        "the slot shows its launch mode and follow action: {labels:?}"
    );
    assert!(
        labels
            .iter()
            .any(|label| label.starts_with("LAUNCH · SCENE 01")),
        "the control strip follows the focused slot"
    );
    // The strip carries the saved values, not just the labels.
    assert_eq!(
        studio
            .project
            .session
            .as_ref()
            .unwrap()
            .launch(clip)
            .map(|launch| launch.mode),
        Some(LaunchMode::Gate)
    );
}

#[test]
fn session_slot_draws_a_progress_ring_for_the_playing_clip() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = launch_set(vec![1, 2]);
    let clip = studio.project.tracks[0].session_slots[&1].id;
    studio.session_active.insert(7, clip);
    studio.playhead_frame = 24_000;
    studio.playing = true;
    studio.playback_view = View::Session;
    studio.compiled_graph_with_live(false).unwrap();
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.studio_session(ui));
        },
    );
    let ring = output.shapes.iter().any(|shape| match &shape.shape {
        egui::epaint::Shape::Path(path) => {
            path.points.len() > 2
                && !path.closed
                && path.stroke.color == egui::epaint::ColorMode::Solid(EG_EMBER)
                && path.points.iter().all(|point| point.y < 200.0)
        }
        _ => false,
    });
    assert!(ring, "the playing slot draws its progress ring");
}

#[test]
fn scene_tempo_applies_at_its_launch_and_survives_reopen() {
    let mut studio = launch_set(vec![1, 2, 3]);
    studio
        .project
        .session
        .as_mut()
        .unwrap()
        .scene_setting_mut(3)
        .tempo = Tempo::from_bpm(140.0).ok();
    studio.session_launch_scene(3);
    assert_eq!(studio.session_scene.map(|(scene, _)| scene), Some(3));
    assert_eq!(
        studio.project.tempo_map.bpm_at(MusicalTime::ZERO).unwrap(),
        140.0,
        "launching the scene applies its tempo at the launch frame"
    );
    // Saved and reopened, the scene keeps the tempo that launching sets.
    let bytes = daw_core::project_to_json(&studio.project, true).unwrap();
    let loaded = daw_core::load_project_bytes(&bytes).unwrap();
    assert_eq!(
        loaded
            .project
            .session
            .as_ref()
            .and_then(|session| session.scene_setting(3))
            .and_then(|setting| setting.tempo),
        Tempo::from_bpm(140.0).ok()
    );
    assert_eq!(
        loaded.project.tempo_map.bpm_at(MusicalTime::ZERO).unwrap(),
        140.0
    );
    // A scene without a tempo leaves the clock alone.
    let before = studio.project.tempo_map.bpm_at(MusicalTime::ZERO).unwrap();
    studio.session_launch_scene(1);
    assert_eq!(
        studio.project.tempo_map.bpm_at(MusicalTime::ZERO).unwrap(),
        before
    );
}

#[test]
fn scene_follow_queues_the_next_scene_on_its_boundary() {
    let mut studio = launch_set(vec![1, 2, 3]);
    studio.playing = true;
    studio.playback_view = View::Session;
    studio
        .project
        .session
        .as_mut()
        .unwrap()
        .scene_setting_mut(1)
        .follow = Some(FollowAction {
        after: FollowAfter::Bars(2),
        chance: 100,
        a: FollowStep::Next,
        b: FollowStep::Stop,
    });
    studio.session_launch_scene(1);
    assert_eq!(studio.session_scene.map(|(scene, _)| scene), Some(1));
    // Two bars at 120 BPM is 192000 frames; the launch grid is one bar, so
    // the request is queued inside the last bar before the boundary.
    studio.playhead_frame = 90_000;
    assert_eq!(
        studio.scene_follow_upkeep(),
        Some(Duration::from_millis(127)),
        "6000 frames early, plus the margin"
    );
    assert_eq!(
        studio.session_scene.map(|(scene, _)| scene),
        Some(1),
        "nothing is queued before the final grid step"
    );
    studio.playhead_frame = 96_000;
    studio.scene_follow_upkeep();
    assert_eq!(
        studio.session_scene.map(|(scene, _)| scene),
        Some(2),
        "the follow action queues the next scene on its boundary"
    );
    // It fires once: the next upkeep belongs to scene 2.
    studio.scene_follow_upkeep();
    assert_eq!(studio.session_scene.map(|(scene, _)| scene), Some(2));
}

#[test]
fn quantization_rounds_to_nearest_positive_step() {
    assert_eq!(snap_piano_tick(270, 240), 240);
    assert_eq!(snap_piano_tick(399, 240), 480);
    assert_eq!(snap_piano_tick(-100, 240), 0);
}

#[test]
fn session_header_has_no_duplicate_mixer_or_add_track_keys() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = Studio::with_sample_rate(44_100);
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.studio_session(ui));
        },
    );
    let labels = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect::<Vec<_>>();
    for duplicate in ["MIXER", "+ MIDI", "+ AUDIO", "+ GROUP"] {
        assert!(
            !labels.iter().any(|label| label == duplicate),
            "Session must not duplicate {duplicate}"
        );
    }
    assert!(
        labels.iter().any(|label| label == "+ SCENE"),
        "scene creation stays local"
    );
    assert!(
        labels.iter().any(|label| label == "STOP ALL"),
        "performance controls stay"
    );
}
