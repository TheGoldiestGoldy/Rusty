// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

#[test]
fn ladder_window_scales_the_keys_with_the_chassis_at_both_pixel_densities() {
    for dpi in [1., 2.] {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = Studio::with_sample_rate(48000);
        studio.assign_native_device(BuiltinKind::Ladder, 0);
        let mut key_size = |width| {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 600.))),
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(dpi);
            let mut draw = |ctx: &egui::Context| {
                egui::CentralPanel::default().show(ctx, |ui| studio.device_editor_compact(ui));
            };
            let _ = ctx.run(input.clone(), &mut draw);
            let output = ctx.run(input, draw);
            output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Rect(key)
                        if key.fill == EG_BONE
                            && key.rect.height() > 25.
                            && key.rect.width() < 45. =>
                    {
                        Some(key.rect.size())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| {
                    panic!(
                        "no visible white key at {width} points, {dpi}x: {:?}",
                        output
                            .shapes
                            .iter()
                            .filter_map(|s| match &s.shape {
                                egui::Shape::Text(t) => Some(t.galley.text()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                    )
                })
        };
        let full = key_size(816.);
        let small = key_size(616.);
        assert!(small.y < full.y - 5.);
        assert!((small.x / full.x - small.y / full.y).abs() < 0.04);
        assert_eq!(key_size(816.), full);
    }
}

#[test]
fn ladder_panel_visits_every_page_and_preserves_a_high_index_edit() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    ctx.style_mut(|s| s.animation_time = 0.);
    let mut studio = Studio::with_sample_rate(48000);
    studio.assign_native_device(BuiltinKind::Ladder, 37);
    let id = studio.selected_track.unwrap();
    let (_, mut v, name) = studio.native_device_of(id).unwrap();
    assert_eq!(name, "walnut bass");
    v[45] = 0.4375;
    studio.set_native_values(id, &v, None);
    for page in 0..BuiltinKind::Ladder.pages().len() {
        studio
            .native_panels
            .insert(id, NativePanelState { page, focus: None });
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.draw_native_device(ui));
        });
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|s| {
                if let egui::Shape::Text(t) = &s.shape {
                    Some(t.galley.text())
                } else {
                    None
                }
            })
            .collect();
        assert!(labels.contains(&"ladder"), "{labels:?}");
        if page == 4 {
            // Walnut bass uses a triangle at -2 octaves. Half a cycle looks
            // like a sawtooth instead of showing the return slope.
            let points = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Path(path) if path.points.len() == 385 => Some(&path.points),
                    _ => None,
                })
                .expect("oscillator preview");
            assert!(points.windows(2).any(|p| p[0].y < p[1].y));
            assert!(points.windows(2).any(|p| p[0].y > p[1].y));
        }
        assert_eq!(studio.native_panels[&id].page, page);
    }
    let bytes = daw_core::project_to_json(&studio.project, false).unwrap();
    let saved = daw_core::load_project_bytes(&bytes).unwrap().project;
    let instrument = saved
        .tracks
        .iter()
        .find(|t| t.id == id)
        .unwrap()
        .instrument
        .as_ref()
        .unwrap();
    assert_eq!(native_values_for(instrument, BuiltinKind::Ladder), v);
}

#[test]
fn ladder_copies_undo_and_export_with_the_project() {
    let mut studio = Studio::with_sample_rate(48_000);
    let first = 77;
    studio.project.tracks = vec![Track::new(first, "keys", TrackKind::Midi)];
    studio.selected_track = Some(first);
    studio.assign_native_device(BuiltinKind::Ladder, 37);
    assert!(
        studio.create_midi_clip_span(first, 0, daw_core::PPQ * 4),
        "{:?}",
        studio.error
    );
    let clip = &mut studio.project.track_mut(first).unwrap().clips[0];
    let ClipKind::Midi(midi) = &mut clip.kind else {
        unreachable!()
    };
    midi.notes = vec![daw_core::MidiNote {
        expression: None,
        step: Default::default(),
        pitch: 60,
        start: daw_core::MusicalTime::from_ticks(0),
        duration: daw_core::MusicalTime::from_ticks(daw_core::PPQ),
        velocity: 100,
        muted: false,
    }];
    let export = |studio: &mut Studio| {
        let schedule = studio.compiled_arrangement_schedule();
        let mut compiled = studio.compiled_plugin_export_graph().unwrap();
        compiled
            .graph
            .set_sequencer(daw_engine::ArrangementSequencer::new(&schedule));
        let mut pcm = Vec::new();
        daw_engine::render_offline(compiled.graph, 24_000, &[], |chunk| {
            pcm.extend_from_slice(chunk);
            Ok::<(), String>(())
        })
        .unwrap();
        pcm
    };
    let loudest = |pcm: &[f32]| pcm.iter().fold(0.0_f32, |peak, x| peak.max(x.abs()));
    let one = loudest(&export(&mut studio));
    assert!(one > 0.01, "{one}");

    // The interface records an edit after each frame; do the same here.
    let observe = |studio: &mut Studio| {
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
    };
    observe(&mut studio);
    studio.duplicate_channels(&[first]);
    observe(&mut studio);
    let ladder = |studio: &Studio| -> Vec<Vec<f32>> {
        studio
            .project
            .tracks
            .iter()
            .filter_map(|track| track.instrument.as_ref())
            .filter(|instrument| instrument.bank == daw_core::LDR3_BANK)
            .map(|instrument| native_values_for(instrument, BuiltinKind::Ladder))
            .collect()
    };
    assert_eq!(
        ladder(&studio),
        vec![daw_core::native_params::ladder::PRESETS[37].values.to_vec(); 2]
    );
    // The duplicated instrument also reaches the mix.
    let two = loudest(&export(&mut studio));
    assert!(two > one * 1.5, "one {one}, two {two}");

    studio.history_step(false);
    assert_eq!(ladder(&studio).len(), 1, "{:?}", studio.error);
    studio.history_step(true);
    assert_eq!(ladder(&studio).len(), 2, "{:?}", studio.error);
}

#[test]
fn ladder_export_follows_automated_release_and_echo() {
    let mut studio = Studio::with_sample_rate(48000);
    studio.assign_native_device(BuiltinKind::Ladder, 0);
    let id = studio.selected_track.unwrap();
    let uid = studio.instrument_key(id).unwrap().1;
    studio
        .project
        .tracks
        .push(Track::new(999, "unrelated", TrackKind::Audio));
    let manual = studio.compiled_plugin_export_graph().unwrap().tail_frames;
    for (param, value) in [(27, 0.75), (44, 0.5), (45, 0.75)] {
        let mut lane = daw_core::AutomationLane::new(AutomationTarget::DeviceParam {
            device_uid: uid,
            param,
        });
        lane.set_point(daw_core::MusicalTime::ZERO, value);
        studio.project.track_mut(id).unwrap().automation.push(lane);
    }
    let automated = studio.compiled_plugin_export_graph().unwrap().tail_frames;
    assert!(automated > 48_000 * 50, "{manual} to {automated}");
    assert_eq!(
        studio
            .compiled_plugin_export_channel(Some(999))
            .unwrap()
            .tail_frames,
        manual
    );
    studio
        .project
        .tracks
        .push(Track::new(998, "group", TrackKind::Group));
    studio.project.track_mut(id).unwrap().group_id = Some(998);
    assert_eq!(
        studio
            .compiled_plugin_export_channel(Some(998))
            .unwrap()
            .tail_frames,
        automated
    );
}

#[test]
fn ladder_partial_patches_agree_with_the_automation_picker() {
    let patch = BuiltinInstrument::native(daw_core::LDR3_BANK, "walnut bass", vec![0.1; 24]);
    let values = native_values_for(&patch, BuiltinKind::Ladder);
    for (i, &v) in values.iter().enumerate() {
        assert_eq!(
            daw_core::params::instrument_param_value(&patch, i as u16),
            Some(v)
        );
    }
}

#[test]
fn ladder_hold_plays_through_note_off_and_releases_at_the_export_boundary() {
    let mut studio = Studio::with_sample_rate(48_000);
    let id = 77;
    studio.project.tracks = vec![Track::new(id, "keys", TrackKind::Midi)];
    studio.selected_track = Some(id);
    studio.assign_native_device(BuiltinKind::Ladder, 0);
    let (_, mut v, _) = studio.native_device_of(id).unwrap();
    v[27] = 0.05; // 20 ms release time constant
    v[37] = 0.25; // arp up
    v[40] = 1.;
    v[41] = 1.; // hold
    studio.set_native_values(id, &v, None);
    assert!(studio.create_midi_clip_span(id, 0, daw_core::PPQ * 4));
    let clip = &mut studio.project.track_mut(id).unwrap().clips[0];
    let ClipKind::Midi(midi) = &mut clip.kind else {
        unreachable!()
    };
    midi.notes = vec![daw_core::MidiNote {
        expression: None,
        step: Default::default(),
        pitch: 60,
        start: daw_core::MusicalTime::ZERO,
        duration: daw_core::MusicalTime::from_ticks(daw_core::PPQ / 2),
        velocity: 100,
        muted: false,
    }];
    // A second note sits exactly on the exclusive end of the print.
    let mut boundary = midi.notes[0].clone();
    boundary.start = daw_core::MusicalTime::from_ticks(daw_core::PPQ * 2);
    boundary.pitch = 67;
    let end = 48_000;
    assert_eq!(studio.tick_to_frame(boundary.start.ticks()), end);
    for (offline, add_boundary) in [(false, false), (true, false), (true, true)] {
        if add_boundary {
            let ClipKind::Midi(midi) = &mut studio.project.track_mut(id).unwrap().clips[0].kind
            else {
                unreachable!()
            };
            midi.notes.push(boundary.clone());
        }
        let mut compiled = studio.compiled_plugin_export_graph().unwrap();
        let schedule = if offline {
            studio.export_schedule_ending_at(end)
        } else {
            studio.compiled_arrangement_schedule()
        };
        compiled
            .graph
            .set_sequencer(ArrangementSequencer::new(&schedule));
        let mut pcm = Vec::new();
        daw_engine::render_offline(compiled.graph, end * 2, &[], |chunk| {
            pcm.extend_from_slice(chunk);
            Ok::<(), String>(())
        })
        .unwrap();
        let peak = |range: std::ops::Range<usize>| {
            pcm[range.start * 2..range.end * 2]
                .iter()
                .copied()
                .map(f32::abs)
                .fold(0., f32::max)
        };
        assert!(peak(36_000..48_000) > 0.01);
        assert!(peak(48_000..48_960) > 0.001, "release was cut");
        let tail = peak(84_000..96_000);
        if offline {
            assert!(tail < 1e-5, "held notes leaked into the tail at {tail}");
        } else {
            assert!(tail > 0.01, "playback lost the latch at {tail}");
        }
    }
}

#[test]
fn ladder_keyboard_labels_each_visible_octave() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48000);
    studio.assign_native_device(BuiltinKind::Ladder, 37);
    studio.keyboard_octave = 3;
    let output = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| studio.draw_native_device(ui));
    });
    for label in ["C6", "C7", "C8"] {
        assert!(
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label)),
            "{label}"
        );
    }
}

#[test]
fn ladder_export_respects_inverted_macro_values() {
    use daw_core::device_rack::MacroMapping;
    let mut studio = Studio::with_sample_rate(48000);
    let mut track = Track::new(1, "keys", TrackKind::Midi);
    let mut rack = DeviceRack {
        uid: 2,
        kind: RackKind::Instrument,
        selector: 0,
        chains: vec![daw_core::device_rack::RackChain::new(3)],
        macros: Default::default(),
    };
    let mut patch = BuiltinInstrument::native(
        daw_core::LDR3_BANK,
        "Init",
        BuiltinKind::Ladder.default_values(),
    );
    patch.uid = 4;
    rack.chains[0].instrument = Some(RackInstrument::Native(Box::new(patch)));
    track.device_chain = Some(daw_core::TrackDeviceChain {
        instrument_rack: Some(2),
        ..Default::default()
    });
    track.racks.push(rack);
    studio.project.tracks = vec![track];
    let patch_tail = studio.compiled_plugin_export_graph().unwrap().tail_frames;
    let control = &mut studio.project.tracks[0].racks[0].macros[0];
    control.value = 1.;
    control.mappings.push(MacroMapping {
        target: MacroTarget::Native { uid: 4, param: 27 },
        min: 1.,
        max: 0.,
    });
    let manual = studio.compiled_plugin_export_graph().unwrap().tail_frames;
    assert!(manual < patch_tail);
    let mut lane = daw_core::AutomationLane::new(AutomationTarget::DeviceParam {
        device_uid: 2,
        param: 0,
    });
    // The increase is smaller than the patch's unmapped release.
    lane.set_point(daw_core::MusicalTime::ZERO, 0.9);
    studio.project.tracks[0].automation.push(lane);
    let automated = studio.compiled_plugin_export_graph().unwrap().tail_frames;
    assert!(
        manual < automated && automated < patch_tail,
        "{manual} {automated} {patch_tail}"
    );
}

#[test]
fn ladder_overlapping_arrangement_notes_release_when_the_loop_wraps() {
    use daw_core::{MidiNote, MusicalTime, PPQ};
    let mut studio = Studio::with_sample_rate(48_000);
    let id = 77;
    studio.project.tracks = vec![Track::new(id, "keys", TrackKind::Midi)];
    studio.selected_track = Some(id);
    studio.assign_native_device(BuiltinKind::Ladder, 0);
    let (_, mut values, _) = studio.native_device_of(id).unwrap();
    values[27] = 0.;
    studio.set_native_values(id, &values, None);
    assert!(studio.create_midi_clip_span(id, 0, PPQ * 6));
    let ClipKind::Midi(midi) = &mut studio.project.track_mut(id).unwrap().clips[0].kind else {
        unreachable!()
    };
    for start in [PPQ, PPQ * 2] {
        midi.notes.push(MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 60,
            start: MusicalTime::from_ticks(start),
            duration: MusicalTime::from_ticks(PPQ * 4),
            velocity: 100,
            muted: false,
        });
    }
    let schedule = studio.compiled_arrangement_schedule();
    let mut compiled = studio.compiled_plugin_export_graph().unwrap();
    compiled
        .graph
        .set_sequencer(ArrangementSequencer::new(&schedule));
    let end = studio.tick_to_frame(PPQ * 4);
    let setup = [EngineCommand::SetArrangementLoop {
        start: 0,
        end,
        enabled: true,
    }];
    let mut pcm = Vec::new();
    daw_engine::render_offline(compiled.graph, end * 2, &setup, |chunk| {
        pcm.extend_from_slice(chunk);
        Ok::<(), String>(())
    })
    .unwrap();
    let peak = |a, b| {
        pcm[(2 * a) as usize..(2 * b) as usize]
            .iter()
            .map(|x| x.abs())
            .fold(0., f32::max)
    };
    assert!(peak(end - 4800, end) > 0.01);
    let gap = peak(end + 4800, end + 9600);
    assert!(gap < 1e-5, "old notes rang into the next lap at {gap}");
    assert!(peak(end + 28_800, end + 38_400) > 0.01);
}

#[test]
fn ladder_end_release_targets_only_its_branch_of_a_mixed_rack() {
    use daw_core::device_rack::RackChain;
    let mut studio = Studio::with_sample_rate(48_000);
    let mut track = Track::new(1, "keys", TrackKind::Midi);
    let mut ladder = BuiltinInstrument::native(
        daw_core::LDR3_BANK,
        "Init",
        BuiltinKind::Ladder.default_values(),
    );
    ladder.uid = 4;
    let mut june = BuiltinInstrument::native(
        daw_core::JUNE6_BANK,
        "Init",
        BuiltinKind::June.default_values(),
    );
    june.uid = 6;
    let mut low = RackChain::new(3);
    low.instrument = Some(RackInstrument::Native(Box::new(ladder)));
    let mut high = RackChain::new(5);
    high.instrument = Some(RackInstrument::Native(Box::new(june)));
    track.racks.push(DeviceRack {
        uid: 2,
        kind: RackKind::Instrument,
        selector: 0,
        chains: vec![low, high],
        macros: Default::default(),
    });
    track.device_chain = Some(daw_core::TrackDeviceChain {
        instrument_rack: Some(2),
        ..Default::default()
    });
    studio.project.tracks = vec![track];
    let end = 48_000;
    let schedule = studio.export_schedule_ending_at(end);
    let releases: Vec<_> = schedule
        .events()
        .iter()
        .filter_map(|(frame, action)| match action.engine_command() {
            Some(EngineCommand::AllNotesOff { node }) if *frame == end => Some(node),
            _ => None,
        })
        .collect();
    let owner = Studio::track_midi_node(1).unwrap();
    assert_eq!(releases, vec![GraphBuilder::rack_insert_node(owner, 4)]);
}
