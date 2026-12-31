// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

fn fixture() -> (egui::Context, Studio) {
    let ctx = eg_test_context();
    let creation = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut studio = Studio::new(&creation, None);
    studio.selected_track = None;
    studio.assign_native_device(BuiltinKind::June, 3);
    (ctx, studio)
}

#[test]
fn june_black_keys_win_and_octaves_stay_in_midi_range() {
    let bounds = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1160.0, 120.0));
    for base in [0, 36, 72] {
        let keys = keyboard_layout(bounds, base);
        assert_eq!(keys.len(), 49);
        assert_eq!(hit(&keys, egui::pos2(32., 28.)), Some(base + 1));
        assert_eq!(hit(&keys, egui::pos2(32., 90.)), Some(base));
        assert_eq!(hit(&keys, egui::pos2(1140., 90.)), Some(base + 48));
        assert!(keys.iter().all(|(n, _, _)| *n < 128));
    }
}

#[test]
fn june_last_lane_reaches_live_voice_and_survives_reload() {
    let (_, mut studio) = fixture();
    let track = studio.selected_track.unwrap();
    let key = studio.instrument_key(track).unwrap();
    let (kind, mut values, name) = studio.native_device_of(track).unwrap();
    assert_eq!(kind, BuiltinKind::June);
    assert_eq!(name, "Velvet Dusk");
    let before = values.clone();
    values[INVERT] = 1.0;
    values[CUT] = 0.654;
    studio.june_change(key, &before, &values);
    let store = studio.instrument_handles.native(&key).unwrap();
    assert_eq!(store.get(INVERT), 1.0);
    assert_eq!(store.get(CUT), 0.654);
    let bytes = serde_json::to_vec(&studio.project).unwrap();
    let mut loaded = daw_core::load_project_bytes(&bytes).unwrap().project;
    let spec = loaded
        .track_mut(track)
        .unwrap()
        .instrument
        .as_ref()
        .unwrap();
    assert_eq!(native_values_for(spec, kind), values);
}

#[test]
fn june_expanded_editor_closes_on_track_change() {
    let (ctx, mut studio) = fixture();
    let id = egui::Id::new(EDIT);
    let key = studio
        .instrument_key(studio.selected_track.unwrap())
        .unwrap();
    ctx.data_mut(|d| {
        d.insert_temp(
            id,
            Editor {
                key,
                ..Editor::default()
            },
        )
    });
    studio.add_midi_track();
    let other = studio.selected_track.unwrap();
    studio.open_channel(key.0);
    studio.click_track_header(other, false);
    studio.arrange_drag.held_channel = Some((other, key.0));
    for width in [1560., 1280., 1024.] {
        let run = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(width, 768.),
                )),
                ..Default::default()
            },
            |ctx| studio.june_window(ctx),
        );
        assert!(!run.shapes.is_empty());
        assert!(ctx.data(|d| d.get_temp::<Editor>(id)).is_some());
    }
    studio.open_channel(other);
    studio.june_window(&ctx);
    assert!(ctx.data(|d| d.get_temp::<Editor>(id)).is_none());
}

#[test]
fn june_export_reserves_the_saved_release() {
    let (_, mut studio) = fixture();
    let key = studio
        .instrument_key(studio.selected_track.unwrap())
        .unwrap();
    let mut p = PRESETS[3].values.to_vec();
    p[RELEASE] = 0.86;
    studio.set_native_values(key.0, &p, None);
    let graph = studio.compiled_graph_with_live(false).unwrap();
    assert!(
        graph.native_spatial_tail_frames() >= (fall(p[RELEASE]) * studio.sample_rate as f32) as u64
    );
}

#[test]
fn june_assignment_bypasses_the_previous_instrument_and_keeps_effects() {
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
    studio.assign_native_device(BuiltinKind::June, 0);
    let t = &studio.project.tracks[0];
    assert_eq!(t.instrument.as_ref().unwrap().bank, daw_core::JUNE6_BANK);
    assert!(!t.live_clap().unwrap().enabled);
    assert!(t.live_inserts[0].enabled);
}

#[test]
fn june_song_export_follows_gate_and_release_automation() {
    let (_, mut studio) = fixture();
    let track = studio.selected_track.unwrap();
    let (_, uid) = studio.instrument_key(track).unwrap();
    let bass = &PRESETS[2];
    studio.set_native_values(track, bass.values, Some(bass.name));
    for (param, value) in [(GATE, 0.0), (RELEASE, 0.94)] {
        let mut lane = daw_core::AutomationLane::new(AutomationTarget::DeviceParam {
            device_uid: uid,
            param: param as u16,
        });
        lane.set_point(MusicalTime::from_ticks(128), value);
        studio
            .project
            .track_mut(track)
            .unwrap()
            .automation
            .push(lane);
    }
    let graph = studio.compiled_graph_with_live(false).unwrap();
    assert!(graph.native_spatial_tail_frames() >= (fall(0.94) * studio.sample_rate as f32) as u64);
}

#[test]
fn june_blinks_only_while_the_song_moves() {
    let ctx = eg_test_context();
    let draw = |time: f64, live: bool| {
        let input = egui::RawInput {
            time: Some(time),
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            repaint::begin_frame(ctx, live, false, false);
            egui::CentralPanel::default().show(ctx, |ui| {
                Panel::new(ui, 844.0, 272.0, 1.0).sunset(ui, DEFAULT_VALUES, true, 0);
            });
        })
        .shapes
    };
    for frame in 0..3 {
        draw(f64::from(frame) / 10.0, false);
    }
    let open = draw(2.0, false);
    // The eyes close 3.84 s into every four seconds.
    assert!(draw(3.9, false) == open, "stopped");
    assert!(draw(7.9, true) != open, "playing");
    assert!(draw(8.3, true) == open, "open again");
}

#[test]
fn june_sunset_without_labels_encodes_all_macros_and_respects_reduced_motion() {
    let ctx = eg_test_context();
    ctx.style_mut(|s| s.animation_time = 0.0);
    let mut times = Vec::new();
    let mut snapshot = None;
    let mut p = DEFAULT_VALUES.to_vec();
    for frame in 0..64 {
        p[DRIFT + frame % 4] = frame as f32 / 64.0;
        let output = ctx.run(
            egui::RawInput {
                time: Some(frame as f64 / 16.0),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let panel = Panel::new(ui, 844.0, 272.0, 1.0);
                    let start = std::time::Instant::now();
                    panel.sunset(ui, &p, true, 0);
                    times.push(start.elapsed());
                });
            },
        );
        assert!(
            !output
                .shapes
                .iter()
                .any(|s| matches!(s.shape, egui::Shape::Text(_)))
        );
        if frame > 4 {
            assert_ne!(snapshot.as_ref(), Some(&output.shapes));
        }
        snapshot = Some(output.shapes);
    }
    let mut still = None;
    for time in [2.0, 3.9] {
        let shapes = ctx
            .run(
                egui::RawInput {
                    time: Some(4.0 + time),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        Panel::new(ui, 844.0, 272.0, 1.0).sunset(ui, &p, true, 0)
                    });
                },
            )
            .shapes;
        if let Some(ref expected) = still {
            assert!(expected == &shapes);
        }
        still = Some(shapes);
    }
    times.sort_unstable();
    println!(
        "JUNE-6 sunset median {:?} across 64 frames",
        times[times.len() / 2]
    );
}

#[test]
fn june_rack_release_uses_reversed_macro_endpoints() {
    use daw_core::device_rack::{MacroMapping, RackChain};
    let (_, mut studio) = fixture();
    let track = studio.selected_track.unwrap();
    let bass = &PRESETS[2];
    studio.set_native_values(track, bass.values, Some(bass.name));
    let t = studio.project.track_mut(track).unwrap();
    let device = t.instrument.take().unwrap();
    let uid = device.uid;
    let mut chain = RackChain::new(833);
    chain.instrument = Some(RackInstrument::Native(Box::new(device)));
    let mut rack = DeviceRack {
        uid: 832,
        kind: RackKind::Instrument,
        selector: 0,
        chains: vec![chain],
        macros: Default::default(),
    };
    rack.macros[0].value = 1.0;
    for (param, min, max) in [(RELEASE, 0.93, 0.2), (GATE, 0.0, 1.0)] {
        rack.macros[0].mappings.push(MacroMapping {
            target: MacroTarget::Native {
                uid,
                param: param as u16,
            },
            min,
            max,
        });
    }
    t.racks.push(rack);
    t.device_chain = Some(daw_core::TrackDeviceChain {
        instrument_rack: Some(832),
        ..Default::default()
    });
    let mut lane = daw_core::AutomationLane::new(AutomationTarget::DeviceParam {
        device_uid: 832,
        param: 0,
    });
    lane.set_point(MusicalTime::ZERO, 1.0);
    lane.set_point(MusicalTime::from_ticks(128), 0.0);
    t.automation.push(lane);
    let graph = studio.compiled_graph_with_live(false).unwrap();
    assert_eq!(
        graph.native_spatial_tail_frames(),
        tail_frames(studio.sample_rate as f32, 0.93, true)
    );
    // A second, static macro can open the envelope even when the
    // starting program uses a gate and only the release is automated.
    let rack = &mut studio.project.track_mut(track).unwrap().racks[0];
    let gate = rack.macros[0].mappings.pop().unwrap();
    rack.macros[1].mappings.push(gate);
    rack.macros[1].value = 0.0;
    let graph = studio.compiled_graph_with_live(false).unwrap();
    assert_eq!(
        graph.native_spatial_tail_frames(),
        tail_frames(studio.sample_rate as f32, 0.93, true)
    );

    // The inverse combination needs the saved long release too.
    let t = studio.project.track_mut(track).unwrap();
    let rack = &mut t.racks[0];
    rack.macros[0].value = 0.0;
    rack.macros[1].value = 1.0;
    t.automation[0].target = AutomationTarget::DeviceParam {
        device_uid: 832,
        param: 1,
    };
    let graph = studio.compiled_graph_with_live(false).unwrap();
    assert_eq!(
        graph.native_spatial_tail_frames(),
        tail_frames(studio.sample_rate as f32, 0.93, true)
    );
}
