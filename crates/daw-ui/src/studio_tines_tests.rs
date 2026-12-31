// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

#[test]
fn tines_factory_edits_round_trip_and_reach_live_handle() {
    let mut studio = Studio::with_sample_rate(48_000);
    for (i, preset) in PRESETS.iter().enumerate() {
        studio.assign_native_device(BuiltinKind::Tines, i);
        let id = studio.selected_track.unwrap();
        let (_, mut values, name) = studio.native_device_of(id).unwrap();
        assert_eq!(name, preset.name);
        assert_eq!(values, preset.values);
        values[15] = 0.815;
        studio.set_native_values(id, &values, None);
        let key = studio.instrument_key(id).unwrap();
        assert_eq!(
            studio.instrument_handles.native(&key).unwrap().get(15),
            0.815
        );
        let bytes = daw_core::project_to_json(&studio.project, false).unwrap();
        let loaded = daw_core::load_project_bytes(&bytes).unwrap();
        let instrument = loaded
            .project
            .tracks
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .instrument
            .as_ref()
            .unwrap();
        assert_eq!(native_values_for(instrument, BuiltinKind::Tines), values);
    }
}

#[test]
fn tines_copies_undo_and_export_with_the_project() {
    let mut studio = Studio::with_sample_rate(48_000);
    let first = 77;
    studio.project.tracks = vec![Track::new(first, "keys", TrackKind::Midi)];
    studio.selected_track = Some(first);
    studio.assign_native_device(BuiltinKind::Tines, 3);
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
    let tines = |studio: &Studio| -> Vec<Vec<f32>> {
        studio
            .project
            .tracks
            .iter()
            .filter_map(|track| track.instrument.as_ref())
            .filter(|instrument| instrument.bank == daw_core::TINES73_BANK)
            .map(|instrument| native_values_for(instrument, BuiltinKind::Tines))
            .collect()
    };
    assert_eq!(tines(&studio), vec![PRESETS[3].values.to_vec(); 2]);
    // Two instruments share the recordings and both reach the mix.
    let two = loudest(&export(&mut studio));
    assert!(two > one * 1.5, "one {one}, two {two}");

    studio.history_step(false);
    assert_eq!(tines(&studio).len(), 1, "{:?}", studio.error);
    studio.history_step(true);
    assert_eq!(tines(&studio).len(), 2, "{:?}", studio.error);
}

#[test]
fn tines_blinks_only_while_the_song_moves() {
    let ctx = eg_test_context();
    let draw = |time: f64, live: bool| {
        let input = egui::RawInput {
            time: Some(time),
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            repaint::begin_frame(ctx, live, false, false);
            egui::CentralPanel::default().show(ctx, |ui| {
                let rect = fx_stage(ui);
                paint_tines(ui, rect, 0, PRESETS[0].values, false);
            });
        })
        .shapes
    };
    for frame in 0..3 {
        draw(1.0 + f64::from(frame) / 10.0, false);
    }
    let open = draw(2.0, false);
    // The eye closes at the start of every four seconds.
    assert!(draw(4.05, false) == open, "stopped");
    assert!(draw(8.05, true) != open, "playing");
    assert!(draw(8.3, true) == open, "open again");
}

#[test]
fn tines_pages_render_without_labels_or_motion() {
    let ctx = eg_test_context();
    ctx.style_mut(|s| s.animation_time = 0.);
    for page in 0..4 {
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let rect = fx_stage(ui);
                paint_tines(ui, rect, page, PRESETS[0].values, false);
            });
        });
        for color in [EG_COBALT, EG_AMBER, EG_BONE, EG_EMBER] {
            assert!(
                out.shapes.iter().any(|s| match &s.shape {
                    egui::Shape::Circle(c) => c.fill == color || c.stroke.color == color,
                    egui::Shape::Rect(r) => r.fill == color,
                    egui::Shape::LineSegment { stroke, .. } => stroke.color == color,
                    _ => false,
                }),
                "page {page} missing {color:?}"
            );
        }
    }
}

#[test]
fn tines_black_keys_take_priority_and_height_sets_velocity() {
    let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(350., 60.));
    let keys = keys(area);
    for &(key, rect, black) in &keys {
        let c = rect.center();
        let pos = if black { c } else { Pos2::new(c.x, 50.) };
        assert_eq!(hit(&keys, pos).unwrap().0, key);
    }
    assert_eq!(hit(&keys, Pos2::new(25., 8.)).unwrap().0, 1);
    assert_eq!(hit(&keys, Pos2::new(25., 48.)).unwrap().0, 2);
    assert!(hit(&keys, Pos2::new(10., 55.)).unwrap().1 > hit(&keys, Pos2::new(10., 5.)).unwrap().1);
    assert_eq!(hit(&keys, Pos2::new(-1., 55.)), None);
}

#[test]
fn tines_assignment_bypasses_the_previous_instrument_and_keeps_effects() {
    let mut studio = Studio::with_sample_rate(48_000);
    let mut track = Track::new(77, "keys", TrackKind::Midi);
    let mut plugin = super::super::plugin_param_tests::fixture_insert("keys.clap".into());
    plugin.uid = 81;
    let mut effect = super::super::plugin_param_tests::fixture_insert("amp.clap".into());
    effect.uid = 82;
    track.live_inserts = vec![effect, plugin];
    track.device_chain = Some(daw_core::TrackDeviceChain {
        instrument: Some(81),
        instrument_rack: None,
        effects: vec![TrackEffectRef::Plugin(82)],
    });
    studio.project.tracks = vec![track];
    studio.selected_track = Some(77);
    studio.assign_native_device(BuiltinKind::Tines, 0);
    let t = &studio.project.tracks[0];
    assert_eq!(t.instrument.as_ref().unwrap().bank, daw_core::TINES73_BANK);
    assert!(!t.live_clap().unwrap().enabled);
    assert!(t.live_inserts[0].enabled);
}

#[test]
fn tines_stage_paint_cost() {
    let ctx = eg_test_context();
    let mut times = Vec::new();
    for frame in 0..64 {
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(424.);
                let rect = fx_stage(ui);
                let start = std::time::Instant::now();
                paint_tines(ui, rect, frame % 4, PRESETS[3].values, false);
                times.push(start.elapsed());
            });
        });
    }
    times.sort_unstable();
    println!(
        "Tines stage median {:?} across {} paints",
        times[times.len() / 2],
        times.len()
    );
}
