// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn studio_with_effect(kind: daw_core::BuiltinEffectKind) -> (Studio, u64, u64) {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks.clear();
    let mut track = Track::new(1, "Presets", TrackKind::Audio);
    let effect = BuiltinEffect::new(kind);
    let uid = effect.uid;
    track.effects.push(effect);
    studio.project.tracks.push(track);
    studio.selected_track = Some(1);
    studio.history = ProjectHistory::new(&studio.project);
    (studio, 1, uid)
}

fn effect_values(studio: &Studio, track: u64, uid: u64) -> [f32; daw_core::EFFECT_PARAM_COUNT] {
    studio
        .effect_chain(track)
        .and_then(|effects| effects.iter().find(|effect| effect.uid == uid))
        .map(BuiltinEffect::param_values)
        .unwrap()
}

#[test]
fn ab_scan_switches_the_live_bank_without_rebuilding_and_undo_restores() {
    let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Eq3);
    let target = PresetTarget::Effect { track, uid };
    let _ = studio.compiled_graph().expect("graph compiles");
    let compiles = studio.graph_compiles;
    let a_values = {
        let mut values = effect_values(&studio, track, uid);
        values[0] = 6.0;
        values
    };
    let values = studio
        .effect_chain_mut(track)
        .unwrap()
        .iter_mut()
        .find(|effect| effect.uid == uid)
        .unwrap();
    for (index, value) in a_values.iter().enumerate() {
        values.set_param_value(index as u16, *value);
    }
    // Establish side A, then edit B and switch.
    studio.switch_ab(target, daw_core::AbSide::B);
    assert_eq!(studio.preset_ab_side(target), Some(daw_core::AbSide::B));
    let mut b_values = effect_values(&studio, track, uid);
    b_values[0] = -9.0;
    let values = studio
        .effect_chain_mut(track)
        .unwrap()
        .iter_mut()
        .find(|effect| effect.uid == uid)
        .unwrap();
    for (index, value) in b_values.iter().enumerate() {
        values.set_param_value(index as u16, *value);
    }
    // Undo must restore this exactly; start history at the B state.
    studio.history = ProjectHistory::new(&studio.project);
    studio.switch_ab(target, daw_core::AbSide::A);
    assert_eq!(effect_values(&studio, track, uid)[0], 6.0);
    assert_eq!(studio.graph_compiles, compiles, "A/B never recompiles");
    assert_eq!(
        studio
            .effect_params
            .get(&(track, uid))
            .map(|bank| bank.get(0)),
        Some(6.0),
        "the running DSP bank took the switch"
    );
    // Undo restores the previous project values.
    let selection = EditorSelection::default();
    studio
        .history
        .observe(&mut studio.project, selection.clone(), false);
    studio.history_step(false);
    assert_eq!(effect_values(&studio, track, uid)[0], -9.0);
    assert!(
        studio.presets.ab.is_empty(),
        "undo drops stale comparison slots"
    );
}

#[test]
fn undo_of_a_knob_only_ab_switch_takes_the_live_path() {
    let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Eq3);
    let target = PresetTarget::Effect { track, uid };
    studio.compiled_graph().expect("graph compiles");
    let set_first = |studio: &mut Studio, value: f32| {
        let effect = studio
            .effect_chain_mut(track)
            .unwrap()
            .iter_mut()
            .find(|effect| effect.uid == uid)
            .unwrap();
        effect.set_param_value(0, value);
    };
    set_first(&mut studio, 6.0);
    studio.switch_ab(target, daw_core::AbSide::B);
    set_first(&mut studio, -9.0);
    // Start history on side B, then switch back to A. The switch changes
    // knob values and the persisted active side, but no graph structure.
    studio.history = ProjectHistory::new(&studio.project);
    studio.switch_ab(target, daw_core::AbSide::A);
    assert_eq!(effect_values(&studio, track, uid)[0], 6.0);
    assert_eq!(studio.project.ab_side(track, uid), daw_core::AbSide::A);
    let before_switch = studio.project.clone();
    let selection = EditorSelection::default();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    let compiles = studio.graph_compiles;
    studio.history_step(false);
    assert_eq!(effect_values(&studio, track, uid)[0], -9.0);
    assert_eq!(studio.project.ab_side(track, uid), daw_core::AbSide::B);
    assert_eq!(
        studio.graph_compiles, compiles,
        "undo of a knob-only A/B switch must not rebuild the graph"
    );
    assert!(
        studio.only_effect_params_differ(&before_switch),
        "A/B bookkeeping is not graph structure"
    );
    assert_eq!(
        studio
            .effect_params
            .get(&(track, uid))
            .map(|bank| bank.get(0)),
        Some(-9.0),
        "undo pushed the restored value to the live bank"
    );
}

#[test]
fn ab_side_survives_a_project_reopen() {
    let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Delay);
    let target = PresetTarget::Effect { track, uid };
    studio.switch_ab(target, daw_core::AbSide::B);
    let bytes = daw_core::project_to_json(&studio.project, true).unwrap();
    let reopened = daw_core::load_project_bytes(&bytes).unwrap();
    assert_eq!(reopened.project.ab_side(track, uid), daw_core::AbSide::B);
    assert_eq!(reopened.file_version, daw_core::CURRENT_SCHEMA_VERSION);
}

#[test]
fn midi_ab_switch_updates_the_project_without_a_graph_rebuild() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks.clear();
    let mut track = Track::new(2, "MIDI", TrackKind::Midi);
    let effect = MidiEffect::new(daw_core::MidiEffectKind::Pitch);
    let uid = effect.uid;
    track.midi_effects.push(effect);
    studio.project.tracks.push(track);
    studio.selected_track = Some(2);
    let target = PresetTarget::Midi { track: 2, uid };
    studio.switch_ab(target, daw_core::AbSide::B);
    let values = studio.project.tracks[0].midi_effects[0].param_values();
    studio.project.tracks[0].midi_effects[0].params[0] = 12.0;
    studio.switch_ab(target, daw_core::AbSide::A);
    assert_eq!(
        studio.project.tracks[0].midi_effects[0].param_values()[0],
        values[0]
    );
    assert!(!studio.fx_rebuild_pending, "MIDI A/B needs no rebuild");
}

#[test]
fn an_unchanged_soundfont_ab_switch_does_not_force_a_rebuild() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks.clear();
    let mut track = Track::new(3, "Strings", TrackKind::Midi);
    track.instrument = Some(BuiltinInstrument::new("Orchestra.sf2", "Strings"));
    studio.project.tracks.push(track);
    studio.selected_track = Some(3);
    let target = PresetTarget::Instrument { track: 3 };
    studio.soundfont_rebuild_pending = false;
    studio.switch_ab(target, daw_core::AbSide::B);
    assert!(studio.error.is_none(), "{:?}", studio.error);
    assert_eq!(studio.preset_ab_side(target), Some(daw_core::AbSide::B));
    assert!(
        !studio.soundfont_rebuild_pending,
        "an unchanged SoundFont payload must not force restart_for_edit"
    );
}

#[test]
fn browsing_factory_presets_applies_them_without_a_rebuild() {
    let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Delay);
    let target = PresetTarget::Effect { track, uid };
    let _ = studio.compiled_graph().expect("graph compiles");
    let compiles = studio.graph_compiles;
    let before = effect_values(&studio, track, uid);
    studio.browse_preset(target, 1);
    assert!(studio.error.is_none(), "{:?}", studio.error);
    let after_first = effect_values(&studio, track, uid);
    assert_ne!(after_first, before);
    assert!(studio.presets.current.contains_key(&target.key()));
    assert_eq!(
        studio.graph_compiles, compiles,
        "preset load never recompiles"
    );
    studio.browse_preset(target, -1);
    assert_ne!(effect_values(&studio, track, uid), after_first);
}

#[test]
fn through_zero_flanger_preset_rebuilds_with_declared_latency() {
    let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Flanger);
    let target = PresetTarget::Effect { track, uid };
    let _ = studio.compiled_graph().expect("graph compiles");
    let reference = daw_engine::beat_effects::flanger_reference_frames(48_000) as u64;
    let factory = |name: &str| {
        let listed = daw_core::factory_effect_presets(daw_core::BuiltinEffectKind::Flanger)
            .iter()
            .find(|preset| preset.name == name)
            .expect("flanger factory preset");
        daw_core::factory_effect_preset(daw_core::BuiltinEffectKind::Flanger, listed)
    };
    // Ordinary flanger presets stay on the live path.
    studio
        .apply_device_preset(target, &factory("Jet"))
        .expect("Jet preset applies");
    assert!(!studio.fx_rebuild_pending, "Jet only changes live knobs");
    // Through-zero changes the reported latency, so it must rebuild.
    studio
        .apply_device_preset(target, &factory("Through Zero"))
        .expect("Through Zero preset applies");
    let effect = studio
        .effect_chain(track)
        .unwrap()
        .iter()
        .find(|effect| effect.uid == uid)
        .unwrap();
    assert!(effect.beat.flanger.through_zero);
    assert!(
        studio.fx_rebuild_pending,
        "Through Zero preset changes graph latency"
    );
    assert_eq!(
        studio
            .compiled_graph_with_live(true)
            .unwrap()
            .node_output_latency(MASTER_ID),
        Some(reference),
    );
    // Leaving through-zero must rebuild back to zero latency too.
    studio.fx_rebuild_pending = false;
    studio
        .apply_device_preset(target, &factory("Jet"))
        .expect("Jet preset applies again");
    assert!(
        studio.fx_rebuild_pending,
        "leaving through-zero changes graph latency"
    );
    assert_eq!(
        studio
            .compiled_graph_with_live(true)
            .unwrap()
            .node_output_latency(MASTER_ID),
        Some(0),
    );
}

#[test]
fn through_zero_ab_switch_rebuilds_reported_latency() {
    let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Flanger);
    let target = PresetTarget::Effect { track, uid };
    let _ = studio.compiled_graph().expect("graph compiles");
    let reference = daw_engine::beat_effects::flanger_reference_frames(48_000) as u64;
    studio.switch_ab(target, daw_core::AbSide::B);
    assert!(studio.error.is_none(), "{:?}", studio.error);
    studio.effect_chain_mut(track).unwrap()[0]
        .beat
        .flanger
        .through_zero = true;
    studio.switch_ab(target, daw_core::AbSide::A);
    assert!(studio.error.is_none(), "{:?}", studio.error);
    assert!(
        !studio.effect_chain(track).unwrap()[0]
            .beat
            .flanger
            .through_zero
    );
    assert!(
        studio.fx_rebuild_pending,
        "returning to A clears through-zero"
    );
    assert_eq!(
        studio
            .compiled_graph_with_live(true)
            .unwrap()
            .node_output_latency(MASTER_ID),
        Some(0),
    );
    studio.fx_rebuild_pending = false;
    studio.switch_ab(target, daw_core::AbSide::B);
    assert!(studio.error.is_none(), "{:?}", studio.error);
    assert!(
        studio.effect_chain(track).unwrap()[0]
            .beat
            .flanger
            .through_zero
    );
    assert!(
        studio.fx_rebuild_pending,
        "returning to B restores through-zero"
    );
    assert_eq!(
        studio
            .compiled_graph_with_live(true)
            .unwrap()
            .node_output_latency(MASTER_ID),
        Some(reference),
    );
}

#[test]
fn a_wrong_family_preset_cannot_be_applied_to_a_card() {
    let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Eq3);
    let target = PresetTarget::Effect { track, uid };
    let before = effect_values(&studio, track, uid);
    let midi = daw_core::midi_effect_preset(&MidiEffect::new(daw_core::MidiEffectKind::Arp), "Arp");
    let error = studio.apply_device_preset(target, &midi).unwrap_err();
    assert!(error.contains("not for a native effect"), "{error}");
    assert_eq!(effect_values(&studio, track, uid), before);
}

#[test]
fn preset_save_dialog_draws_without_editing_the_project() {
    let ctx = eg_test_context();
    let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Chorus);
    let before = studio.project.clone();
    studio.presets.dialog = Some(PresetSaveDialog {
        target: PresetTarget::Effect { track, uid },
        name: "Dialog Chorus".into(),
    });
    let output = ctx.run(egui::RawInput::default(), |ctx| {
        studio.draw_preset_save_dialog(ctx);
    });
    assert!(!output.shapes.is_empty());
    assert_eq!(studio.project, before);
    assert!(studio.presets.dialog.is_some());
}

#[test]
fn broken_preset_files_are_skipped_without_hiding_good_ones() {
    let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Eq8);
    let root =
        std::env::temp_dir().join(format!("rusty-preset-broken-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let store = daw_core::PresetStore::new(root.clone());
    let good = daw_core::effect_preset(
        &BuiltinEffect::new(daw_core::BuiltinEffectKind::Eq8),
        "Good Curve",
    );
    store.save(&good).unwrap();
    let broken = root.join("native_effect/eq8/Broken.rustypreset");
    fs::create_dir_all(broken.parent().unwrap()).unwrap();
    fs::write(&broken, b"{not a preset").unwrap();
    studio.presets.loaded = true;
    studio.presets.store = Some(store);
    studio.refresh_presets();
    assert_eq!(studio.presets.user.len(), 1);
    assert_eq!(studio.presets.errors.len(), 1);
    let (_, choices) = studio
        .preset_choices(PresetTarget::Effect { track, uid })
        .unwrap();
    assert!(
        choices
            .iter()
            .any(|choice| choice.preset.name == "Good Curve")
    );
    assert!(!choices.iter().any(|choice| choice.preset.name == "Broken"));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn saving_and_browsing_presets_uses_the_user_folder() {
    let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Filter);
    let root = std::env::temp_dir().join(format!("rusty-preset-ui-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    studio.presets.loaded = true;
    studio.presets.store = Some(daw_core::PresetStore::new(root.clone()));
    studio.refresh_presets();
    let target = PresetTarget::Effect { track, uid };
    studio.save_preset_as(target, "Wobble User");
    assert!(studio.error.is_none(), "{:?}", studio.error);
    studio.refresh_presets();
    assert_eq!(studio.presets.user.len(), 1);
    studio.ensure_preset_choices("native_effect/filter");
    let choices = studio.presets.choices.get("native_effect/filter").unwrap();
    assert!(
        choices
            .iter()
            .any(|choice| choice.preset.name == "Wobble User")
    );
    assert!(
        choices.len() > daw_core::factory_effect_presets(daw_core::BuiltinEffectKind::Filter).len()
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn rack_preset_saves_from_channel_and_recalls_mappings_with_new_ids() {
    use daw_core::device_rack::{MacroMapping, RackChain};

    let root = std::env::temp_dir().join(format!("rusty-rack-preset-ui-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let store = daw_core::PresetStore::new(root.clone());
    let mut source = Studio::with_sample_rate(48_000);
    source.project = Project::new("Source rack", Tempo::default());
    let mut track = Track::new(1, "Source", TrackKind::Audio);
    let mut effect = BuiltinEffect::new(BuiltinEffectKind::Utility);
    effect.uid = 7;
    let mut chain = RackChain::new(3);
    chain.devices.push(RackDevice::Builtin(Box::new(effect)));
    let mut rack = DeviceRack {
        uid: 2,
        kind: RackKind::Audio,
        selector: 0,
        chains: vec![chain, RackChain::new(4)],
        macros: Default::default(),
    };
    let param = daw_core::EffectParam::UtilityGain as u16;
    rack.macros[0].value = 0.6;
    rack.macros[0].mappings.push(MacroMapping {
        target: MacroTarget::Native { uid: 7, param },
        min: 0.8,
        max: 0.2,
    });
    track.racks.push(rack);
    track.device_chain = Some(daw_core::TrackDeviceChain {
        effects: vec![TrackEffectRef::Rack(2)],
        ..Default::default()
    });
    source.project.tracks.push(track);
    source.presets.store = Some(store.clone());
    let target = PresetTarget::Rack { track: 1, uid: 2 };
    source.save_preset_dialog(target);
    assert_eq!(source.presets.dialog.as_ref().unwrap().target, target);
    source.save_preset_as(target, "Parallel utility");
    assert!(source.error.is_none(), "{:?}", source.error);
    let [saved] = source.presets.user.as_slice() else {
        panic!("one saved preset")
    };

    let mut destination = Studio::with_sample_rate(48_000);
    destination.project = Project::new("Destination rack", Tempo::default());
    destination
        .project
        .tracks
        .push(Track::new(10, "Destination", TrackKind::Audio));
    destination.selected_track = Some(10);
    for _ in 0..2 {
        destination.apply_preset_from_library(
            &saved.preset,
            store.id_for(&saved.path),
            Some(saved.path.clone()),
        );
        assert!(destination.error.is_none(), "{:?}", destination.error);
    }
    let [first, second] = destination.project.tracks[0].racks.as_slice() else {
        panic!("two inserted racks")
    };
    assert_ne!(first.uid, 2);
    assert_ne!(first.uid, second.uid);
    for rack in [first, second] {
        let RackDevice::Builtin(child) = &rack.chains[0].devices[0] else {
            panic!("utility in recalled rack")
        };
        assert_ne!(child.uid, 7);
        assert_eq!(rack.macros[0].value, 0.6);
        assert_eq!(
            rack.macros[0].mappings[0],
            MacroMapping {
                target: MacroTarget::Native {
                    uid: child.uid,
                    param
                },
                min: 0.8,
                max: 0.2,
            }
        );
    }
    assert!(destination.fx_rebuild_pending);
    assert!(destination.compiled_graph_with_live(false).is_ok());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rack_preset_with_unavailable_instrument_files_does_not_change_the_project() {
    use daw_core::device_rack::RackChain;

    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Missing rack media", Tempo::default());
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    let original = studio.project.clone();
    let pending = studio.fx_rebuild_pending;
    let compiles = studio.graph_compiles;
    let soundfont = BuiltinInstrument::new("rusty-unavailable-rack-test.sf2", "Strings");
    let multisampler = BuiltinInstrument::multisampler(MultiSamplerState {
        sfz: Some(SampleRef::File {
            path: PathBuf::from("/nonexistent/rusty-rack-preset-test.sfz"),
        }),
        ..Default::default()
    });
    for (device, expected) in [
        (soundfont, "SoundFont bank"),
        (multisampler, "MULTI-SAMPLER instrument file"),
    ] {
        let mut chain = RackChain::new(3);
        chain.instrument = Some(RackInstrument::Native(Box::new(device)));
        let rack = DeviceRack {
            uid: 2,
            kind: RackKind::Instrument,
            selector: 0,
            chains: vec![chain],
            macros: Default::default(),
        };
        let preset = daw_core::preset::rack_preset(&rack, "Missing instrument");
        studio.apply_preset_from_library(&preset, "missing-preset".into(), None);
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains(expected)),
            "{:?}",
            studio.error
        );
        assert_eq!(studio.project, original);
        assert!(studio.presets.current.is_empty());
        assert_eq!(studio.fx_rebuild_pending, pending);
        assert_eq!(studio.graph_compiles, compiles);
        assert!(!studio.soundfont_library.loading());
        assert!(studio.multi_samples.slots.is_empty());
    }
}

#[test]
fn library_presets_section_lists_factory_and_user_presets() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.browser_ready = true;
    let root =
        std::env::temp_dir().join(format!("rusty-preset-library-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let store = daw_core::PresetStore::new(root.clone());
    let preset = daw_core::effect_preset(
        &BuiltinEffect::new(daw_core::BuiltinEffectKind::Delay),
        "Library Echo",
    );
    store.save(&preset).unwrap();
    studio.presets.loaded = true;
    studio.presets.store = Some(store);
    studio.refresh_presets();
    studio.browser_section = BrowserSection::Presets;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
            ..Default::default()
        },
        |ctx| studio.studio_browser(ctx),
    );
    let labels: Vec<String> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text().replace('\u{2009}', "")),
            _ => None,
        })
        .collect();
    assert!(
        labels
            .iter()
            .any(|text| text.to_lowercase().contains("factory effect presets")),
        "{labels:?}"
    );
    assert!(
        labels.iter().any(|text| text.contains("Library Echo")),
        "{labels:?}"
    );
    let _ = fs::remove_dir_all(root);
}
