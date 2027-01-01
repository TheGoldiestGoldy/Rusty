// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn studio_with_master() -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("master ui", daw_core::Tempo::default());
    studio.selected_track = None;
    studio.master_focus = None;
    studio.history = ProjectHistory::new(&studio.project);
    studio
}

#[test]
fn mix_mf01_locked_manual_apply_changes_nothing() {
    for readonly in [false, true] {
        let mut studio = studio_with_master();
        if readonly {
            studio.read_only = Some("newer project".into());
        } else {
            studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
        }
        let before = serde_json::to_vec(&studio.project).expect("serialize");
        let revision = studio.history.revision();
        let dirty = studio.dirty;
        let undo_len = studio.history.undo_len();
        assert!(!studio.apply_recipe_now(
            MasteringRecipe::CleanFinish,
            RecipeTarget::Master,
            false,
        ));
        assert_eq!(
            serde_json::to_vec(&studio.project).expect("serialize"),
            before
        );
        assert_eq!(studio.history.revision(), revision);
        assert_eq!(studio.dirty, dirty);
        assert_eq!(studio.history.undo_len(), undo_len);
        assert!(
            studio
                .insert_lock_reason()
                .is_some_and(|reason| studio.status == reason)
        );
        // The same call succeeds once unlocked, so the lock caused the refusal.
        studio.read_only = None;
        studio.midi_take = None;
        assert!(
            studio.apply_recipe_now(MasteringRecipe::CleanFinish, RecipeTarget::Master, false,)
        );
    }
}

#[test]
fn locked_library_explains_the_actual_reason_and_unlocks_after_the_take() {
    for tools in [false, true] {
        for readonly in [false, true] {
            let mut studio = studio_with_master();
            studio.select_master();
            studio.browser_section = BrowserSection::Mastering;
            studio.mastering.tools_tab = tools;
            let name = if tools { "EQ3" } else { "Clean Finish" };
            if readonly {
                studio.read_only = Some("newer project".into());
            } else {
                studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
            }
            let ctx = eg_test_context();
            let draw = |studio: &mut Studio, events| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 680.0))),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            studio.mastering_library_header(ui);
                            studio.mastering_browser(ui, "", &mut Vec::new());
                        });
                    },
                )
            };
            let frame = draw(&mut studio, vec![]);
            let reason = studio.insert_lock_reason().unwrap();
            assert!(reason.contains(if readonly {
                "read-only"
            } else {
                "stop recording"
            }));
            let labels = frame
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some((t.galley.text(), t.pos + t.galley.size() * 0.5)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert!(labels.iter().any(|(s, _)| *s == reason), "{labels:?}");
            let pos = labels.iter().find(|(s, _)| *s == name).unwrap().1;
            let help = || {
                ctx.data(|d| d.get_temp::<HoverHelpPass>(hover_help_pass_id()))
                    .unwrap()
                    .explicit
                    .unwrap()
                    .text
                    .body
            };
            let _ = draw(&mut studio, vec![egui::Event::PointerMoved(pos)]);
            assert_eq!(help(), reason);
            let before = studio.project.clone();
            for pressed in [true, false, true, false] {
                let _ = draw(
                    &mut studio,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
            assert_eq!(studio.project, before);
            studio.midi_take = None;
            studio.read_only = None;
            let _ = draw(&mut studio, vec![]);
            let _ = draw(&mut studio, vec![egui::Event::PointerMoved(pos)]);
            assert!(help().contains("double-click"), "{}", help());
        }
    }
}

#[test]
fn channel_move_uses_only_the_primary_release_point() {
    let ctx = eg_test_context();
    let gap = Rect::from_min_size(Pos2::new(30.0, 30.0), Vec2::splat(24.0));
    let inside = gap.center();
    let outside = Pos2::new(80.0, 80.0);
    let effect = TrackEffectRef::Builtin(42);
    let frame = |events| {
        let mut moved = None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::splat(400.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    moved = channel_move_target(ui, gap, 7, None);
                });
            },
        );
        moved
    };
    frame(vec![]);
    for (button, pos, later, accepted) in [
        (egui::PointerButton::Secondary, inside, inside, false),
        (egui::PointerButton::Primary, outside, inside, false),
        (egui::PointerButton::Primary, inside, outside, true),
    ] {
        egui::DragAndDrop::set_payload(&ctx, ChannelEffectDrag { track: 7, effect });
        let moved = frame(vec![
            egui::Event::PointerButton {
                pos,
                button,
                pressed: false,
                modifiers: Default::default(),
            },
            egui::Event::PointerMoved(later),
        ]);
        assert_eq!(moved, accepted.then_some(effect));
    }
}

#[test]
fn bus_label_follows_channel_moves_instead_of_storage_order() {
    let mut studio = studio_with_master();
    studio
        .project
        .tracks
        .push(Track::new(7, "Bus", TrackKind::Group));
    assert!(studio.apply_recipe_now(MasteringRecipe::ClearCentre, RecipeTarget::Track(7), false));
    let ids = studio.mastering.active.as_ref().unwrap().module_ids.clone();
    assert!(studio.move_channel_effect(
        7,
        TrackEffectRef::Builtin(ids[1]),
        Some(TrackEffectRef::Builtin(ids[0]))
    ));
    assert_eq!(
        studio.recipe_signal_order(studio.mastering.active.as_ref().unwrap()),
        "UTILITY → EQ3"
    );
}

#[test]
fn implicit_bus_insert_never_targets_the_track_behind_master() {
    let mut studio = studio_with_master();
    studio
        .project
        .tracks
        .push(Track::new(7, "Bus", TrackKind::Group));
    studio.selected_track = Some(7);
    studio.select_master();
    studio.request_recipe(MasteringRecipe::DrumGlue, None);
    assert!(studio.project.tracks[0].effects.is_empty());
    assert!(studio.status.contains("select an audio"));
    studio.request_recipe(MasteringRecipe::DrumGlue, Some(RecipeTarget::Track(7)));
    assert!(!studio.project.tracks[0].effects.is_empty());
}

#[test]
fn late_builtin_drop_rechecks_insert_lock_on_master_and_track() {
    for master in [true, false] {
        let mut studio = studio_with_master();
        studio
            .project
            .tracks
            .push(Track::new(7, "Bus", TrackKind::Group));
        studio.selected_track = Some(7);
        studio.master_focus = None;
        if master {
            studio.select_master();
        }
        assert!(studio.can_add_effect());
        studio.read_only = Some("newer project".into());
        studio.add_builtin_effect_at(BuiltinEffectKind::Eq3, DeviceInsertPosition::Auto);
        assert!(
            studio.project.tracks[0].effects.is_empty() && studio.project.master.effects.is_empty()
        );
        studio.read_only = None;
        studio.session_record_target = Some(SessionRecordTarget {
            track: 7,
            scene: 1,
            overdub: None,
            bars: None,
        });
        studio.add_builtin_effect(BuiltinEffectKind::Eq3);
        assert!(
            studio.project.tracks[0].effects.is_empty() && studio.project.master.effects.is_empty()
        );
        studio.session_record_target = None;
        studio.add_builtin_effect(BuiltinEffectKind::Eq3);
        assert_eq!(
            studio.project.tracks[0].effects.len() + studio.project.master.effects.len(),
            1
        );
    }
}

#[test]
fn clean_finish_cards_share_a_frame_and_keep_names_through_reorder_and_bypass() {
    let mut studio = studio_with_master();
    studio.request_recipe(MasteringRecipe::CleanFinish, None);
    studio.project.master.effects.swap(0, 1);
    studio.project.master.effects[0].enabled = false;
    assert_eq!(
        studio.recipe_signal_order(studio.mastering.active.as_ref().unwrap()),
        "COMP → EQ3 → LIMITER"
    );
    let bytes = daw_core::project_to_json(&studio.project, false).unwrap();
    let mut studio = studio_with_master();
    studio.project = daw_core::load_project_bytes(&bytes).unwrap().project;
    studio.select_master();
    assert!(studio.mastering.active.is_none());
    let before = studio.project.clone();
    let ctx = eg_test_context();
    let frame = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 500.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default()
                .show(ctx, |ui| studio.draw_effect_chain(ui, DEVICE_HEIGHT));
        },
    );
    let mut titles = Vec::new();
    let mut names = 0;
    let mut cards = Vec::new();
    for s in &frame.shapes {
        match &s.shape {
            egui::Shape::Text(t) if ["COMP", "EQ3", "LIMITER"].contains(&t.galley.text()) => {
                titles.push(t.galley.text())
            }
            egui::Shape::Text(t) if t.galley.text().starts_with("Clean Finish") => names += 1,
            egui::Shape::Rect(r) if r.fill == EG_CARBON && r.rect.width() > 200.0 => {
                cards.push(r.rect)
            }
            _ => {}
        }
    }
    assert_eq!(titles, ["COMP", "EQ3", "LIMITER"]);
    assert_eq!(names, 3);
    assert_eq!(cards.len(), 3, "{cards:?}");
    for rect in &cards {
        let width = effect_box_width(BuiltinEffectKind::Compressor);
        assert!((rect.width() - width).abs() <= 1.0, "{cards:?}");
        assert!((rect.height() - DEVICE_HEIGHT).abs() <= 1.0, "{cards:?}");
    }
    assert_eq!(studio.project, before);
}

#[test]
fn drag_moves_one_master_device_without_swapping_or_losing_its_neighbours() {
    let mut chain = daw_core::mastering::recipe_effects(MasteringRecipe::CleanFinish);
    let original = chain.clone();
    let first = original[0].uid;
    assert!(move_master_insert(&mut chain, first, None));
    assert_eq!(
        chain,
        [
            original[1].clone(),
            original[2].clone(),
            original[0].clone()
        ]
    );
    assert!(move_master_insert(&mut chain, first, Some(original[1].uid)));
    for (uid, gap) in [
        (0, None),
        (first, Some(0)),
        (first, Some(first)),
        (first, Some(original[1].uid)),
    ] {
        assert!(!move_master_insert(&mut chain, uid, gap));
    }
    assert_eq!(chain, original);
}

#[test]
fn native_inserts_share_one_frame_even_for_wide_or_long_editors() {
    let mut studio = studio_with_master();
    studio.select_master();
    for kind in BUILTIN_EFFECTS {
        studio.project.master.effects = vec![BuiltinEffect::new(kind)];
        let ctx = eg_test_context();
        for _ in 0..2 {
            let frame = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 500.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| studio.draw_effect_chain(ui, DEVICE_HEIGHT));
                },
            );
            let card = frame
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Rect(r) if r.fill == EG_CARBON && r.rect.width() > 200.0 => {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing face for {kind:?}"));
            assert!(
                (card.width() - effect_box_width(kind)).abs() <= 1.0,
                "{kind:?} {card:?}"
            );
            assert!(
                (card.height() - DEVICE_HEIGHT).abs() <= 1.0,
                "{kind:?} {card:?}"
            );
        }
    }
}

#[test]
fn explicit_add_opens_master_and_crossing_an_arrangement_lane_keeps_it_open() {
    let ctx = eg_test_context();
    let mut studio = studio_with_master();
    studio.browser_section = BrowserSection::Mastering;
    studio
        .project
        .tracks
        .push(Track::new(4, "Drums", TrackKind::Audio));
    studio.selected_track = Some(4);
    let mut draw = |events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(230.0, 420.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    studio.mastering_browser(ui, "", &mut Vec::new());
                });
            },
        )
    };
    let frame = draw(vec![]);
    let pos = frame
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "add" => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        })
        .expect("visible add action");
    for pressed in [true, false] {
        let _ = draw(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
    }
    assert_eq!(studio.project.master.effects.len(), 3);
    assert!(studio.master_selected());
    studio
        .project
        .tracks
        .push(Track::new(5, "Keys", TrackKind::Midi));
    let cross_keys = |studio: &mut Studio| {
        let draw = |studio: &mut Studio, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 600.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
                },
            );
        };
        draw(studio, vec![egui::Event::PointerGone]);
        let lane = ctx
            .read_response(egui::Id::new(("arrangement_track_lane", 5_u64)))
            .unwrap();
        let pos = Pos2::new(700.0, lane.rect.center().y);
        draw(studio, vec![egui::Event::PointerMoved(pos)]);
        assert_eq!(studio.detail, Detail::Channel);
        assert_eq!(studio.selected_track, Some(4));
    };
    cross_keys(&mut studio);
    assert_eq!(studio.displayed_channel(), Some(MASTER_CHANNEL_KEY));
    studio.request_recipe(MasteringRecipe::DrumGlue, Some(RecipeTarget::Track(4)));
    cross_keys(&mut studio);
    assert_eq!(studio.displayed_channel(), Some(4));
    assert!(studio.recipe_panel_shown(RecipeTarget::Track(4)));
}

#[test]
fn small_master_dock_can_reach_devices_and_return_to_audition() {
    let mut studio = studio_with_master();
    studio.request_recipe(MasteringRecipe::CleanFinish, None);
    let ctx = eg_test_context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let frame = |studio: &mut Studio| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1060.0, 245.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.master_channel_panel(ui));
            },
        )
    };
    let _ = frame(&mut studio);
    for (devices, expected) in [(true, "EQ3"), (false, "MASTER")] {
        studio.mastering.jump_to_devices = Some(devices);
        let _ = frame(&mut studio);
        let _ = frame(&mut studio);
        let visible = frame(&mut studio).shapes.into_iter().any(|s| {
                matches!(&s.shape, egui::Shape::Text(t)
                    if t.galley.text() == expected && s.clip_rect.contains(t.pos + t.galley.size() * 0.5))
            });
        assert!(visible, "cannot navigate to {expected} in a short dock");
    }
}

/// CPU time this thread has used. A cost limit measured by the wall clock also
/// counts the time other programs held the processor.
fn thread_cpu_time() -> std::time::Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is a valid `timespec` for the call to fill in.
    let status = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    assert_eq!(status, 0);
    std::time::Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[test]
fn clean_finish_stages_are_distinct_without_labels_and_sleep_at_rest() {
    use std::time::Duration;
    let ctx = eg_test_context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut drawings = Vec::new();
    for effect in daw_core::mastering::recipe_effects(MasteringRecipe::CleanFinish) {
        let mut total = Duration::ZERO;
        for pass in 0..64 {
            let frame = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(312.0, 150.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let rect = fx_stage(ui);
                        let start = thread_cpu_time();
                        paint_fx_stage(ui, rect, &effect);
                        if pass >= 4 {
                            total += thread_cpu_time() - start;
                        }
                    });
                },
            );
            if pass == 63 {
                assert_eq!(
                    frame.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
                    Duration::MAX
                );
                assert!(
                    frame
                        .shapes
                        .iter()
                        .all(|s| !matches!(s.shape, egui::Shape::Text(_)))
                );
                assert!(!drawings.contains(&frame.shapes));
                drawings.push(frame.shapes);
            }
        }
        eprintln!(
            "Clean Finish {:?} stage paint {:?}",
            effect.kind,
            total / 60
        );
        assert!(total / 60 < Duration::from_millis(1));
    }
}

#[test]
fn master_actions_are_not_duplicated_and_bus_keeps_undo() {
    fn labels(studio: &mut Studio, target: RecipeTarget) -> Vec<String> {
        let ctx = eg_test_context();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 1000.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if target.is_master() {
                        studio.mastering_master_tools(ui);
                    }
                    studio.mastering_recipe_panel(ui, target);
                });
            },
        );
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }
    let mut studio = studio_with_master();
    for active in [false, true] {
        if active {
            studio.request_recipe(MasteringRecipe::CleanFinish, None);
        }
        let text = labels(&mut studio, RecipeTarget::Master);
        assert_eq!(
            text.iter().filter(|label| *label == "save chain…").count(),
            1,
            "{text:?}"
        );
        assert_eq!(
            text.iter().filter(|label| *label == "undo").count(),
            1,
            "{text:?}"
        );
    }
    studio
        .project
        .tracks
        .push(Track::new(7, "Bus", TrackKind::Group));
    assert!(studio.apply_recipe_now(MasteringRecipe::DrumGlue, RecipeTarget::Track(7), false));
    let text = labels(&mut studio, RecipeTarget::Track(7));
    assert_eq!(
        text.iter().filter(|label| *label == "undo").count(),
        1,
        "{text:?}"
    );
}

#[test]
fn empty_master_applies_clean_finish_and_keeps_one_undo_step() {
    let mut studio = studio_with_master();
    studio.request_recipe(MasteringRecipe::CleanFinish, None);
    assert_eq!(studio.project.master.effects.len(), 3);
    assert!(studio.master_selected());
    assert_eq!(studio.detail, Detail::Channel);
    assert!(studio.mastering.active.is_some());
    assert!(studio.fx_rebuild_pending);
    let applied = studio.project.clone();
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    studio.history_step(false);
    assert_ne!(studio.project, applied);
    assert!(
        studio.project.master.effects.is_empty(),
        "one undo removes all inserted modules"
    );
    studio.history_step(true);
    assert_eq!(
        studio.project.master.effects.len(),
        3,
        "redo restores the chain"
    );
    assert_eq!(
        studio
            .project
            .master
            .effects
            .iter()
            .map(|effect| effect.kind)
            .collect::<Vec<_>>(),
        applied
            .master
            .effects
            .iter()
            .map(|effect| effect.kind)
            .collect::<Vec<_>>()
    );
}

#[test]
fn recipe_controls_write_through_to_real_parameters_and_survive_reorder() {
    let mut studio = studio_with_master();
    studio.request_recipe(MasteringRecipe::CleanFinish, None);
    let active = studio.mastering.active.clone().unwrap();
    studio.set_active_recipe_control(&active, 0, 3.0);
    let eq = studio
        .project
        .master
        .effects
        .iter()
        .find(|e| e.kind == BuiltinEffectKind::Eq3)
        .unwrap();
    assert_eq!(eq.gains_db[2], 3.0);
    assert_eq!(eq.gains_db[0], -1.5);
    // Insert an extra device before the recipe modules; the control still
    // addresses the mapped device by uid, not by absolute chain position.
    studio
        .project
        .master
        .effects
        .insert(0, BuiltinEffect::new(BuiltinEffectKind::Delay));
    let ordered = studio.active_recipe_effects(&active).unwrap();
    assert_eq!(
        daw_core::read_recipe_control(&ordered, active.recipe, 0).unwrap(),
        3.0
    );
    studio.set_active_recipe_control(&active, 1, 100.0);
    let comp = studio
        .project
        .master
        .effects
        .iter()
        .find(|e| e.kind == BuiltinEffectKind::Compressor)
        .unwrap();
    assert_eq!(comp.ratio, 4.0);
}

#[test]
fn recipe_controls_do_not_modify_the_project_during_capture() {
    for kind in ["audio", "midi", "session"] {
        let mut studio = studio_with_master();
        studio.request_recipe(MasteringRecipe::CleanFinish, None);
        let active = studio.mastering.active.clone().unwrap();
        studio.dirty = false;
        if kind == "audio" {
            studio.recorder = Some(ActiveRecording {
                input_stream: None,
                #[cfg(feature = "native-pipewire")]
                native: None,
                tap: None,
                timing: None,
                stop: Arc::new(AtomicBool::new(false)),
                worker: None,
                dropped: Arc::new(AtomicU64::new(0)),
                path: PathBuf::new(),
                track_id: 1,
                start_frame: 0,
                arm_frame: 0,
                armed_ns: 0,
                clock: Arc::new(CaptureClock::default()),
                output_delay_frames: 0,
                calibration: None,
                preview: Arc::new(CapturePreview::new()),
                alignment: RecordingAlignment::default(),
                progress_frames: 0,
                progress_at: Instant::now(),
                passes: None,
            });
        } else if kind == "midi" {
            studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
        } else {
            let (control, _) = daw_engine::create_engine(studio.compiled_graph().unwrap());
            studio.session_performance = Some(SessionPerformanceCapture {
                ticket: 1,
                telemetry: Arc::clone(control.telemetry()),
                graph_swaps: 0,
                awaiting_fresh_graph: false,
                interrupted_end: None,
                tracks: Vec::new(),
                mix: None,
                ending: false,
                return_to_arrangement: false,
                failure: None,
            });
        }
        let before = studio.project.clone();
        studio.set_active_recipe_control(&active, 0, 3.0);
        assert!(
            studio.project == before,
            "{kind} capture changed the project"
        );
        assert!(!studio.dirty, "{kind} capture marked the project dirty");
    }
}

#[test]
fn fresh_audio_driver_resends_unchanged_audition_state() {
    let mut studio = studio_with_master();
    studio.mastering.before = true;
    studio.mastering.mono = true;
    let key = (true, 0.0_f32.to_bits(), true);
    studio.mastering.sent_monitor = Some(key);
    let graph = studio.compiled_graph().unwrap();
    let config = DriverConfig {
        promote_realtime: false,
        ..DriverConfig::default()
    };
    let driver = studio
        .open_playback_route(graph, &config)
        .expect("private null ALSA route");
    studio.driver = Some(driver);
    assert_eq!(
        studio.mastering.sent_monitor, None,
        "a new engine needs a fresh command"
    );
    studio.push_master_monitor();
    assert_eq!(studio.mastering.sent_monitor, Some(key));
}

#[test]
fn acquiring_fresh_and_parked_drivers_seeds_monitor_before_start() {
    let mut studio = studio_with_master();
    studio.mastering.before = true;
    studio.mastering.mono = true;
    let config = DriverConfig {
        promote_realtime: false,
        ..DriverConfig::default()
    };
    let graph = studio.compiled_graph().unwrap();
    let first = studio
        .acquire_driver(graph, &config, None)
        .expect("private null ALSA route");
    assert_eq!(
        studio.mastering.sent_monitor,
        Some((true, 0.0_f32.to_bits(), true))
    );
    let telemetry = Arc::clone(first.telemetry());
    studio.driver = Some(first);
    studio.park_driver();
    studio.mastering.before = false;
    studio.mastering.mono = false;
    let graph = studio.compiled_graph().unwrap();
    let second = studio
        .acquire_driver(graph, &config, None)
        .expect("reuse parked route");
    assert!(
        Arc::ptr_eq(&telemetry, second.telemetry()),
        "the parked driver was not reused"
    );
    assert_eq!(
        studio.mastering.sent_monitor,
        Some((false, 0.0_f32.to_bits(), false))
    );
}

#[test]
fn existing_chain_opens_preview_instead_of_silently_appending() {
    let mut studio = studio_with_master();
    studio
        .project
        .master
        .effects
        .push(BuiltinEffect::new(BuiltinEffectKind::Limiter));
    let before = studio.project.clone();
    studio.request_recipe(MasteringRecipe::Punch, None);
    assert_eq!(
        studio.project, before,
        "existing chain waits for the preview choice"
    );
    assert!(matches!(
        studio.mastering.pending,
        Some(PendingMasteringApply::Recipe { .. })
    ));
    // explicit replace works only when confirmed through apply path
    assert!(studio.apply_recipe_now(MasteringRecipe::Punch, RecipeTarget::Master, true));
    assert_eq!(studio.project.master.effects.len(), 2);
    assert_eq!(
        studio.project.master.effects[0].kind,
        BuiltinEffectKind::Glue
    );
}

#[test]
fn capture_guard_refuses_chain_insertion() {
    let mut studio = studio_with_master();
    let (control, _) = daw_engine::create_engine(studio.compiled_graph().unwrap());
    studio.session_performance = Some(SessionPerformanceCapture {
        ticket: 1,
        telemetry: Arc::clone(control.telemetry()),
        graph_swaps: 0,
        awaiting_fresh_graph: false,
        interrupted_end: None,
        tracks: Vec::new(),
        mix: None,
        ending: false,
        return_to_arrangement: false,
        failure: None,
    });
    let before = studio.project.clone();
    studio.request_recipe(MasteringRecipe::CleanFinish, None);
    assert_eq!(studio.project, before);
    assert!(studio.project.master.effects.is_empty());
    assert!(!studio.apply_recipe_now(MasteringRecipe::CleanFinish, RecipeTarget::Master, false,));
    assert_eq!(studio.project, before);
}

#[test]
fn saved_master_variation_loads_with_limiter_replace_and_keeps_old_modules() {
    let mut punch = studio_with_master();
    punch.request_recipe(MasteringRecipe::Punch, None);
    let preset =
        daw_core::master_chain_preset(&punch.project.master.effects, "punch variation").unwrap();
    let mut studio = studio_with_master();
    studio.request_recipe(MasteringRecipe::CleanFinish, None);
    studio.request_master_variation(preset.clone(), "id".into(), None);
    assert!(matches!(
        studio.mastering.pending,
        Some(PendingMasteringApply::Variation { .. })
    ));
    assert!(studio.apply_variation_now(&preset, true));
    // Eq3 + Compressor kept, old limiter replaced, Glue + Limiter added.
    assert_eq!(
        studio
            .project
            .master
            .effects
            .iter()
            .map(|effect| effect.kind)
            .collect::<Vec<_>>(),
        vec![
            BuiltinEffectKind::Eq3,
            BuiltinEffectKind::Compressor,
            BuiltinEffectKind::Glue,
            BuiltinEffectKind::Limiter,
        ]
    );
}

#[test]
fn full_chain_recipe_reports_unsafe_replacement_identity() {
    let mut studio = studio_with_master();
    let mut eq = BuiltinEffect::new(BuiltinEffectKind::Eq3);
    let mut limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
    eq.uid = 42;
    limiter.uid = 42;
    studio.project.master.effects = vec![eq, limiter];
    for _ in 0..5 {
        studio
            .project
            .master
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Delay));
    }
    let before = studio.project.clone();
    studio.request_recipe(MasteringRecipe::Punch, None);
    assert!(
        studio
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("missing or duplicate device ID")
    );
    assert!(studio.mastering.pending.is_none());
    assert_eq!(studio.project, before);

    studio.mastering.pending = Some(PendingMasteringApply::Recipe {
        recipe: MasteringRecipe::Punch,
        target: RecipeTarget::Master,
    });
    let ctx = eg_test_context();
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        studio.mastering_preview_window(ctx)
    });
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 1000.0))),
            ..Default::default()
        },
        |ctx| studio.mastering_preview_window(ctx),
    );
    let text = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        text.contains("missing or duplicate device ID"),
        "preview: {text}"
    );
    assert!(!text.contains("replace limiter + apply"));
    assert_eq!(studio.project, before);
}

#[test]
fn preview_shows_identity_error_for_recipe_and_variation() {
    let mut source = studio_with_master();
    source.request_recipe(MasteringRecipe::Punch, None);
    let preset = daw_core::master_chain_preset(&source.project.master.effects, "punch").unwrap();
    let mut studio = studio_with_master();
    let mut eq = BuiltinEffect::new(BuiltinEffectKind::Eq3);
    let mut limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
    eq.uid = 42;
    limiter.uid = 42;
    studio.project.master.effects = vec![eq, limiter];
    let before = studio.project.clone();
    for pending in [
        PendingMasteringApply::Recipe {
            recipe: MasteringRecipe::Punch,
            target: RecipeTarget::Master,
        },
        PendingMasteringApply::Variation {
            preset: Box::new(preset.clone()),
            name: "punch".into(),
        },
    ] {
        studio.mastering.pending = Some(pending);
        let ctx = eg_test_context();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            studio.mastering_preview_window(ctx)
        });
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 1000.0))),
                ..Default::default()
            },
            |ctx| studio.mastering_preview_window(ctx),
        );
        let text = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            text.contains("missing or duplicate device ID"),
            "preview: {text}"
        );
        assert!(
            !text.contains("replace limiter + apply"),
            "unsafe action must not appear"
        );
        assert_eq!(studio.project, before);
    }
}

fn browser_texts(studio: &mut Studio, ctx: &egui::Context) -> Vec<String> {
    studio.browser_ready = true;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 3200.0))),
            ..Default::default()
        },
        |ctx| studio.studio_browser(ctx),
    );
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text().replace('\u{2009}', "")),
            _ => None,
        })
        .collect()
}

#[test]
fn locked_effect_rows_stop_advertising_drag_until_capture_ends() {
    for section in [BrowserSection::All, BrowserSection::Effects] {
        let mut studio = studio_with_master();
        studio.browser_section = section;
        studio.search = "EQ3".into();
        let ctx = eg_test_context();
        studio.session_record_target = Some(SessionRecordTarget {
            track: 7,
            scene: 1,
            overdub: None,
            bars: None,
        });
        let labels = browser_texts(&mut studio, &ctx);
        assert!(labels.iter().any(|label| label == "LOCKED"), "{labels:?}");
        studio.session_record_target = None;
        let labels = browser_texts(&mut studio, &ctx);
        assert!(labels.iter().any(|label| label == "EQ3"), "{labels:?}");
        assert!(!labels.iter().any(|label| label == "LOCKED"), "{labels:?}");
    }
}

#[test]
fn all_recipe_rows_match_master_and_bus_queries() {
    for (query, expected, absent) in [
        ("clean finish", "Clean Finish", "Drum Glue"),
        ("drum glue", "Drum Glue", "Clean Finish"),
    ] {
        let mut studio = studio_with_master();
        let ctx = eg_test_context();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 1000.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    studio.all_recipe_browser(ui, query, &mut Vec::new())
                });
            },
        );
        let text = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(text.contains(expected), "query {query}: {text}");
        assert!(!text.contains(absent), "query {query}: {text}");
    }
}

#[test]
fn all_library_search_finds_and_activates_master_and_bus_recipes() {
    for (query, name, bus) in [
        ("clean finish", "Clean Finish", false),
        ("drum glue", "Drum Glue", true),
    ] {
        let mut studio = studio_with_master();
        if bus {
            studio
                .project
                .tracks
                .push(Track::new(7, "Drums", TrackKind::Group));
            studio.selected_track = Some(7);
            studio.master_focus = None;
        } else {
            studio.select_master();
        }
        studio.browser_section = BrowserSection::All;
        studio.search = query.into();
        let ctx = eg_test_context();
        let labels = browser_texts(&mut studio, &ctx);
        assert!(
            labels.iter().any(|label| label.contains(name)),
            "All search {query}: {labels:?}"
        );
        studio.library_selected = Some(format!("recipe:{name}"));
        assert!(
            studio
                .library
                .visible
                .iter()
                .any(|(id, _)| Some(id) == studio.library_selected.as_ref())
        );
        ctx.memory_mut(|memory| memory.request_focus(library_keyboard_id()));
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 3200.0))),
                events: vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| studio.studio_browser(ctx),
        );
        let effects = if bus {
            &studio.project.tracks[0].effects
        } else {
            &studio.project.master.effects
        };
        assert!(!effects.is_empty(), "All search did not activate {name}");
    }
}

#[test]
fn focused_library_enter_does_not_activate_a_row_filtered_since_last_draw() {
    for id in ["recipe:Clean Finish", "fx:EQ3"] {
        let mut studio = studio_with_master();
        studio.select_master();
        studio.browser_section = BrowserSection::All;
        let ctx = eg_test_context();
        let _ = browser_texts(&mut studio, &ctx);
        assert!(
            studio
                .library
                .visible
                .iter()
                .any(|(visible, _)| visible == id),
            "row {id} missing"
        );
        studio.library_selected = Some(id.into());
        studio.search = "no matching item at all".into();
        ctx.memory_mut(|memory| memory.request_focus(library_keyboard_id()));
        let before = studio.project.clone();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 3200.0))),
                events: vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| studio.studio_browser(ctx),
        );
        assert_eq!(studio.project, before, "stale focused row {id} inserted");
    }
}

#[test]
fn hidden_recipe_and_effect_rows_cannot_be_inserted_by_keyboard() {
    fn enter(studio: &mut Studio) {
        let ctx = eg_test_context();
        let _ = ctx.run(
            egui::RawInput {
                modifiers: egui::Modifiers::COMMAND,
                events: vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                }],
                ..Default::default()
            },
            |ctx| studio.library_mastering_keyboard(ctx),
        );
    }
    for id in ["recipe:Clean Finish", "fx:EQ3"] {
        for filter in ["search", "favourite", "colour", "category"] {
            let mut studio = studio_with_master();
            studio.select_master();
            studio.browser_section = BrowserSection::Mastering;
            studio.library_selected = Some(id.into());
            match filter {
                "search" => studio.search = "no matching item at all".into(),
                "favourite" => studio.library.filter.favourites = true,
                "colour" => studio.library.filter.colour = Some(2),
                _ if id.starts_with("recipe:") => studio.browser_section = BrowserSection::Mixing,
                _ => studio.browser_section = BrowserSection::Instruments,
            }
            let before = studio.project.clone();
            enter(&mut studio);
            assert_eq!(
                studio.project, before,
                "hidden {id} inserted through {filter}"
            );
        }
    }
    for id in ["recipe:Clean Finish", "fx:EQ3"] {
        let mut studio = studio_with_master();
        studio.select_master();
        studio.browser_section = BrowserSection::Mastering;
        studio.library_selected = Some(id.into());
        studio.mastering.tools_tab = id.starts_with("recipe:");
        let before = studio.project.clone();
        enter(&mut studio);
        assert_eq!(
            studio.project, before,
            "hidden {id} inserted from another tab"
        );
        studio.mastering.tools_tab = !studio.mastering.tools_tab;
        enter(&mut studio);
        assert!(
            !studio.project.master.effects.is_empty(),
            "visible {id} did not insert"
        );
    }
}

#[test]
fn library_enter_inserts_without_launching_a_session_clip() {
    for id in ["recipe:Clean Finish", "fx:EQ3"] {
        for command in [false, true] {
            let mut studio = studio_with_master();
            let mut track = Track::new(7, "Session", TrackKind::Midi);
            track.session_slots.insert(
                1,
                Clip {
                    id: 100,
                    start: MusicalTime::ZERO,
                    duration: MusicalTime::from_ticks(PPQ),
                    kind: ClipKind::Midi(MidiClip::default()),
                    scale_override: None,
                    groove: None,
                    color: None,
                    envelopes: Vec::new(),
                    session_capture: None,
                    take_id: None,
                },
            );
            studio.project.tracks.push(track);
            studio.select_master();
            studio.view = View::Session;
            studio.session_slot = Some((7, 1));
            studio.browser_section = BrowserSection::All;
            let ctx = eg_test_context();
            let _ = browser_texts(&mut studio, &ctx);
            studio.library_selected = Some(id.into());
            ctx.memory_mut(|memory| {
                memory.surrender_focus(library_keyboard_id());
                memory.surrender_focus(egui::Id::new("source_search"));
            });
            let modifiers = if command {
                egui::Modifiers::COMMAND
            } else {
                egui::Modifiers::NONE
            };
            let mut events = Vec::new();
            if !command {
                events.push(egui::Event::PointerMoved(studio.library.panel.center()));
            }
            events.push(egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            });
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 3200.0))),
                    modifiers,
                    events,
                    ..Default::default()
                },
                |ctx| {
                    studio.studio_browser(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| studio.session_keys(ui));
                },
            );
            assert!(
                !studio.project.master.effects.is_empty(),
                "{id} did not insert"
            );
            assert!(
                studio.session_active.is_empty(),
                "{id}, command {command}: Session also launched"
            );
        }
    }
}

#[test]
fn mixing_and_mastering_browser_is_searchable_and_keyboard_can_insert() {
    let ctx = eg_test_context();
    let mut studio = studio_with_master();
    studio.browser_section = BrowserSection::Mastering;
    let labels = browser_texts(&mut studio, &ctx);
    let text = labels.join(" | ").to_lowercase();
    for name in [
        "clean finish",
        "punch",
        "acoustic",
        "warm finish",
        "bass control",
        "smooth top",
        "stereo check",
    ] {
        assert!(
            text.contains(name),
            "mastering library missed {name}: {text}"
        );
    }
    assert!(
        text.contains("peak guard") && text.contains("withheld"),
        "withheld note missing: {text}"
    );
    assert!(!text.contains("spectrum"), "tool on the chains tab: {text}");
    studio.mastering.tools_tab = true;
    let text = browser_texts(&mut studio, &ctx).join(" | ").to_lowercase();
    assert!(
        text.contains("spectrum") && !text.contains("clean finish"),
        "{text}"
    );
    assert!(
        text.contains("measure") && text.contains("process"),
        "role legend missing: {text}"
    );
    studio.mastering.tools_tab = false;

    studio.browser_section = BrowserSection::Mixing;
    let labels = browser_texts(&mut studio, &ctx);
    let text = labels.join(" | ").to_lowercase();
    for name in [
        "drum glue",
        "even level",
        "clear centre",
        "spectrum",
        "tuner",
        "limiter",
    ] {
        assert!(text.contains(name), "mixing library missed {name}: {text}");
    }
    assert!(
        text.contains("measures") && text.contains("processes sound"),
        "mixing roles missing: {text}"
    );

    // Search narrows recipes in Mastering.
    studio.browser_section = BrowserSection::Mastering;
    studio.search = "acoustic".into();
    let labels = browser_texts(&mut studio, &ctx);
    let text = labels.join(" | ").to_lowercase();
    assert!(text.contains("acoustic"), "{text}");
    assert!(
        !text.contains("clean finish"),
        "search should hide non-matching chains: {text}"
    );
    studio.search.clear();

    // Ctrl+Enter inserts the selected row anywhere; plain Enter in Session
    // is reserved when the pointer is not over the Library.
    studio.library_selected = Some("recipe:Acoustic".into());
    studio.view = View::Session;
    ctx.memory_mut(|memory| memory.surrender_focus(egui::Id::new("source_search")));
    let before = studio.project.clone();
    let plain = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 3200.0))),
            events: vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| studio.library_mastering_keyboard(ctx),
    );
    drop(plain);
    assert_eq!(
        studio.project, before,
        "plain Enter away from library is left to Session"
    );
    let ctrl = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 3200.0))),
            modifiers: egui::Modifiers::COMMAND,
            events: vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            ..Default::default()
        },
        |ctx| studio.library_mastering_keyboard(ctx),
    );
    drop(ctrl);
    assert_eq!(
        studio
            .project
            .master
            .effects
            .iter()
            .map(|effect| effect.kind)
            .collect::<Vec<_>>(),
        vec![
            BuiltinEffectKind::Eq3,
            BuiltinEffectKind::Compressor,
            BuiltinEffectKind::Limiter
        ],
    );
    assert!(studio.mastering.active.is_some());
}

#[test]
fn undo_restores_replaced_limiter_automation_mapping_and_redo_restores_recipe_and_reopen() {
    let mut studio = studio_with_master();
    let mut old_limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
    old_limiter.beat.ceiling_db = -3.0;
    let old_uid = old_limiter.uid;
    studio.project.master.effects.push(old_limiter);
    let mut lane = AutomationLane::new(AutomationTarget::MasterDevice {
        device_uid: old_uid,
        param: 38,
    });
    lane.set_point(MusicalTime::ZERO, 0.6);
    studio.project.master.automation.push(lane);
    studio
        .project
        .midi_mappings
        .push(daw_core::midi_map::MidiMapping {
            port: "Private Test Port".into(),
            channel: Some(1),
            control: daw_core::midi_map::MidiControl::Cc(21),
            mode: daw_core::midi_map::MidiLearnMode::Absolute,
            min: 0.0,
            max: 1.0,
            takeover: daw_core::midi_map::MidiTakeover::default(),
            target: daw_core::midi_map::MidiTarget::Param(AutomationTarget::MasterDevice {
                device_uid: old_uid,
                param: 38,
            }),
        });
    let envelope = daw_core::model::ClipEnvelope {
        lane: AutomationLane::new(AutomationTarget::MasterDevice {
            device_uid: old_uid,
            param: 38,
        }),
        loop_ticks: None,
    };
    let clip = daw_core::Clip {
        id: 100,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(daw_core::PPQ),
        kind: daw_core::ClipKind::Audio(daw_core::AudioClip::new("take.wav".into())),
        scale_override: None,
        groove: None,
        color: None,
        envelopes: vec![envelope],
        session_capture: None,
        take_id: None,
    };
    let mut track = Track::new(7, "Session automation", TrackKind::Audio);
    track.session_slots.insert(1, clip.clone());
    track.take_lanes.push(daw_core::model::TakeLane {
        id: 101,
        take: daw_core::Clip { id: 102, ..clip },
        partial: false,
    });
    studio.project.tracks.push(track);
    studio
        .project
        .clone()
        .prepare_session()
        .expect("valid session and audio take");
    studio.history = ProjectHistory::new(&studio.project);
    let before = studio.project.clone();
    studio.request_recipe(MasteringRecipe::CleanFinish, None);
    // Existing limiter forces the review dialog, no mutation yet.
    assert_eq!(studio.project, before);
    assert!(studio.apply_recipe_now(MasteringRecipe::CleanFinish, RecipeTarget::Master, true));
    let after = studio.project.clone();
    assert_eq!(after.master.effects.len(), 3);
    assert_eq!(after.master.automation.len(), 1);
    assert_eq!(after.midi_mappings.len(), 1);
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    studio.history_step(false);
    assert_eq!(
        studio.project, before,
        "one undo restores device, automation and mapping"
    );
    studio.history_step(true);
    assert_eq!(studio.project, after, "redo restores the recipe chain");
    // Save/reopen preserves every inserted module and dead automation.
    let json =
        String::from_utf8(daw_core::project_to_json(&studio.project, false).unwrap()).unwrap();
    let reopened: Project = serde_json::from_str(&json).unwrap();
    assert_eq!(reopened.master, studio.project.master);
    assert_eq!(reopened.midi_mappings, studio.project.midi_mappings);
}

#[test]
fn drop_apply_routes_bus_recipes_to_track_and_master_recipes_to_master_only() {
    let mut studio = studio_with_master();
    let track = Track::new(1, "Drums", TrackKind::Group);
    studio.project.tracks.push(track);
    studio.apply_library_drop(
        Some(1),
        LibraryItem::MasteringRecipe(MasteringRecipe::DrumGlue),
    );
    assert_eq!(studio.project.tracks[0].effects.len(), 1);
    assert_eq!(
        studio.project.tracks[0].effects[0].kind,
        BuiltinEffectKind::Glue
    );
    assert!(studio.project.master.effects.is_empty());
    let before = studio.project.clone();
    studio.request_recipe(MasteringRecipe::CleanFinish, Some(RecipeTarget::Track(1)));
    assert_eq!(
        studio.project, before,
        "a master chain dropped on a track is refused"
    );
    studio.apply_master_drop(LibraryItem::MasteringRecipe(MasteringRecipe::CleanFinish));
    assert_eq!(studio.project.master.effects.len(), 3);
    // Gap drops exclude recipe rows (see library_effect_drop_on); the
    // enclosing destination handles them.
}

#[test]
fn mix_mf01_full_master_recipe_drop_changes_nothing() {
    let recipe = MasteringRecipe::CleanFinish;
    let target = RecipeTarget::Master;
    let capacity = daw_core::MAX_SERIAL_EFFECTS;
    let fits = capacity - recipe.def().modules.len();
    let mut studio = studio_with_master();
    // Build the fixture directly. No earlier recipe attempt may leave an error
    // or dirty the project before the drop under test.
    for uid in 0..capacity {
        let mut effect = BuiltinEffect::new(BuiltinEffectKind::Eq3);
        effect.uid = 10_000 + uid as u64;
        studio.project.master.effects.push(effect);
    }
    for count in [capacity, fits + 1] {
        studio.project.master.effects.truncate(count);
        studio.history = ProjectHistory::new(&studio.project);
        studio.error = None;
        assert!(!studio.dirty);
        let before = studio.project.clone();
        let revision = studio.history.revision();
        let steps = studio.history.undo_len();
        let refusal = daw_core::plan_recipe(&studio.project, target, recipe, true)
            .expect_err("not enough space even after limiter replacement");
        studio.apply_master_drop(LibraryItem::MasteringRecipe(recipe));
        assert!(studio.mastering.pending.is_none());
        assert_eq!(studio.project, before);
        assert!(!studio.dirty);
        assert_eq!(studio.history.undo_len(), steps);
        assert_eq!(studio.history.revision(), revision);
        assert_eq!(studio.error, Some(refusal));
    }

    // Removing one more EQ allows the whole recipe. Commit that removal
    // separately so each undo must restore exactly one change.
    let before = studio.project.clone();
    studio.project.master.effects.pop().expect("last filler");
    studio.error = None;
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    let steps = studio.history.undo_len();
    let with_room = serde_json::to_vec(&studio.project).expect("serialize");
    studio.apply_master_drop(LibraryItem::MasteringRecipe(recipe));
    assert!(matches!(
        studio.mastering.pending.take(),
        Some(PendingMasteringApply::Recipe { recipe: requested, target: owner })
            if requested == recipe && owner == target
    ));
    assert!(studio.error.is_none());
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        with_room
    );
    assert!(studio.apply_recipe_now(recipe, target, false));
    assert_eq!(studio.project.master.effects.len(), capacity);
    assert_ne!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        with_room
    );
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    assert_eq!(studio.history.undo_len(), steps + 1);
    studio.history_step(false);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        with_room
    );
    studio.history_step(false);
    assert_eq!(
        studio.project, before,
        "the filler removal is its own undo step"
    );
}

#[test]
fn mix_mf01_master_variation_waits_until_the_take_ends() {
    let mut donor = studio_with_master();
    donor.request_recipe(MasteringRecipe::Punch, None);
    let preset = daw_core::master_chain_preset(&donor.project.master.effects, "punch")
        .expect("valid variation");
    let mut studio = studio_with_master();
    studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
    let before = studio.project.clone();
    let revision = studio.history.revision();
    let steps = studio.history.undo_len();
    assert!(!studio.dirty && studio.mastering.pending.is_none());
    studio.request_master_variation(preset.clone(), "punch".into(), None);
    assert!(
        studio.status.contains("finish the take"),
        "{}",
        studio.status
    );
    assert_eq!(studio.project, before);
    assert!(!studio.dirty && studio.mastering.pending.is_none());
    assert_eq!(studio.history.undo_len(), steps);
    assert_eq!(studio.history.revision(), revision);

    studio.midi_take = None;
    studio.request_master_variation(preset, "punch".into(), None);
    assert!(studio.dirty && studio.error.is_none());
    assert_eq!(
        studio.project.master.effects.len(),
        donor.project.master.effects.len()
    );
    assert!(!studio.project.master.effects.is_empty());
    for (actual, expected) in studio
        .project
        .master
        .effects
        .iter()
        .zip(&donor.project.master.effects)
    {
        let mut expected = expected.clone();
        expected.uid = actual.uid;
        assert_eq!(*actual, expected);
    }
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    assert_eq!(studio.history.undo_len(), steps + 1);
    studio.history_step(false);
    assert_eq!(studio.project, before);
}

#[test]
fn library_drop_acceptance_matches_recipe_destinations() {
    use daw_core::recipe_effects;
    let master = LibraryItem::MasteringRecipe(MasteringRecipe::CleanFinish);
    let bus = LibraryItem::MasteringRecipe(MasteringRecipe::DrumGlue);
    assert!(library_item_accepts(&master, Some(TrackKind::Master)));
    for kind in [
        TrackKind::Audio,
        TrackKind::Midi,
        TrackKind::Group,
        TrackKind::Return,
    ] {
        assert!(!library_item_accepts(&master, Some(kind)));
    }
    for kind in [TrackKind::Audio, TrackKind::Midi, TrackKind::Group] {
        assert!(library_item_accepts(&bus, Some(kind)));
    }
    assert!(!library_item_accepts(&bus, Some(TrackKind::Master)));
    assert!(!library_item_accepts(&bus, None));
    let labels = format!("{} {}", master.label(), bus.label());
    assert!(labels.contains("Clean Finish") && labels.contains("master"));
    assert!(labels.contains("Drum Glue") && labels.contains("bus"));
    let _ = recipe_effects(MasteringRecipe::CleanFinish);
}

#[test]
fn mastered_export_matches_playback_and_the_final_file_is_measured_after_resampling_dither() {
    let mut studio = studio_with_master();
    let mut track = Track::new(1, "Synth", TrackKind::Midi);
    track.volume = 0.8;
    track.clips.push(Clip {
        id: 10,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(4 * PPQ),
        kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 60,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(2 * PPQ),
            velocity: 110,
            muted: false,
        }])),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    studio.project.tracks.push(track);
    studio.request_recipe(MasteringRecipe::CleanFinish, None);
    assert_eq!(studio.project.master.effects.len(), 3);
    studio.fx_rebuild_pending = false;
    let frames = studio.tick_to_frame(4 * PPQ);
    let schedule = studio.compiled_arrangement_schedule();
    let directory =
        std::env::temp_dir().join(format!("rusty-ux18-05-export-{}", std::process::id()));
    fs::create_dir_all(&directory).unwrap();
    let wav = directory.join("mastered.wav");
    let graph = studio.compiled_graph_with_live(false).unwrap();
    render_mix_to_wav(graph, &schedule, frames, &wav, 48_000).unwrap();
    let exported: Vec<f32> = hound::WavReader::open(&wav)
        .unwrap()
        .into_samples::<f32>()
        .map(Result::unwrap)
        .collect();
    let peak = exported
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    assert!(peak > 0.01, "mastered mix is audible: {peak}");
    let ceiling = 10_f32.powf(-1.0 / 20.0);
    assert!(
        peak <= ceiling + 1.5e-3,
        "sample peak respects the recipe ceiling: {peak}"
    );

    let mut graph = studio.compiled_graph_with_live(false).unwrap();
    graph.set_sequencer(ArrangementSequencer::new(&schedule));
    let (mut controller, mut engine) = daw_engine::create_engine(graph);
    controller
        .immediate(EngineCommand::SetGain {
            node: METRONOME_ID,
            gain: 0.0,
        })
        .unwrap();
    controller.seek_arrangement(0, 1).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut played = Vec::new();
    let mut buffer = vec![0.0_f32; 257 * 2];
    while played.len() < exported.len() {
        engine.process_interleaved(&mut buffer, 2);
        played.extend_from_slice(&buffer);
    }
    played.truncate(exported.len());
    assert_eq!(
        exported, played,
        "recipe export matches live playback sample for sample"
    );

    // Export the rendered master file at 96 kHz with TPDF dither and 24-bit
    // PCM: the final measurement decodes the actual encoded file.
    let encoded = directory.join("mastered-96k.wav");
    let options = ExportOptions {
        format: ExportFormat::Wav24,
        rate: Some(96_000),
        dither: DitherMode::Tpdf,
        normalize: ExportNormalize::Off,
        ..ExportOptions::default()
    };
    let measured = write_export_pcm(
        &wav,
        &encoded,
        frames,
        96_000,
        &options,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    assert!(
        measured.peak > 0.01 && measured.peak.is_finite(),
        "final file peak {measured:?}"
    );
    assert!(
        measured.lufs.is_some(),
        "final file loudness measured: {measured:?}"
    );
    // Normalization is an explicit choice after the mastered chain; the
    // peak-normalized file is measured from its own decoded output.
    let normalized = directory.join("mastered-normalized.wav");
    let mut normalized_options = options;
    normalized_options.normalize = ExportNormalize::Peak;
    normalized_options.dither = DitherMode::Truncation;
    let normalized_measure = write_export_pcm(
        &wav,
        &normalized,
        frames,
        96_000,
        &normalized_options,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    assert!(
        normalized_measure.peak >= measured.peak,
        "normalization can raise the file: {normalized_measure:?} vs {measured:?}"
    );
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn master_latency_matches_engine_rack_and_sets_meter_readout() {
    let mut studio = studio_with_master();
    let kinds = [BuiltinEffectKind::Limiter, BuiltinEffectKind::Saturator];
    let effects: Vec<_> = kinds.iter().map(|kind| BuiltinEffect::new(*kind)).collect();
    let latency = chain_latency_frames(&effects, 48_000);
    let rack = daw_engine::effects::EffectRack::prepare(&effects, 48_000);
    assert_eq!(latency, rack.latency_samples());
    assert!(latency > 0);
    studio.request_recipe(MasteringRecipe::CleanFinish, None);
    assert!(chain_latency_frames(&studio.project.master.effects, 48_000) > 0);
}

#[test]
fn replacement_is_offered_when_only_the_replaced_chain_fits() {
    let mut studio = studio_with_master();
    for kind in [
        BuiltinEffectKind::Eq3,
        BuiltinEffectKind::Compressor,
        BuiltinEffectKind::Utility,
        BuiltinEffectKind::Eq3,
        BuiltinEffectKind::Compressor,
        BuiltinEffectKind::Limiter,
    ] {
        studio.project.master.effects.push(BuiltinEffect::new(kind));
    }
    let before = studio.project.clone();
    assert!(
        daw_core::plan_recipe(
            &studio.project,
            RecipeTarget::Master,
            MasteringRecipe::CleanFinish,
            false
        )
        .is_err()
    );
    let replacement = daw_core::plan_recipe(
        &studio.project,
        RecipeTarget::Master,
        MasteringRecipe::CleanFinish,
        true,
    )
    .unwrap();
    assert_eq!(replacement.final_order.len(), 8);
    studio.request_recipe(MasteringRecipe::CleanFinish, None);
    assert_eq!(studio.project, before);
    assert!(
        studio.mastering.pending.is_some(),
        "offer the valid replacement"
    );
}

#[test]
fn bus_recipe_previews_existing_plugin_order_before_applying() {
    let mut studio = studio_with_master();
    let mut track = Track::new(1, "Bus", TrackKind::Audio);
    track.live_inserts.push(daw_core::ClapLiveInsert {
        uid: 42,
        bundle: "/tmp/TestEffect.clap".into(),
        class_id: "test".into(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: None,
    });
    track.racks.push(daw_core::device_rack::DeviceRack {
        uid: 43,
        kind: daw_core::device_rack::RackKind::Audio,
        selector: 0,
        chains: vec![daw_core::device_rack::RackChain::new(44)],
        macros: Default::default(),
    });
    studio.project.tracks.push(track);
    let before = studio.project.clone();
    let plan = daw_core::plan_recipe(
        &studio.project,
        RecipeTarget::Track(1),
        MasteringRecipe::DrumGlue,
        false,
    )
    .unwrap();
    let display = recipe_preview_order(&studio.project, &plan);
    assert!(display.starts_with("TestEffect → RACK → "), "{display}");
    studio.request_recipe(MasteringRecipe::DrumGlue, Some(RecipeTarget::Track(1)));
    assert_eq!(studio.project, before, "preview must precede mutation");
    assert!(studio.mastering.pending.is_some());
}
