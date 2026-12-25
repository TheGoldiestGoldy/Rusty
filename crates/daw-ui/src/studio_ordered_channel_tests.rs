// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn library_drop_before_a_native_card_round_trips_and_undoes_in_signal_order() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks.clear();
    let mut track = Track::new(1, "Channel", TrackKind::Audio);
    let eq = BuiltinEffect::new(BuiltinEffectKind::Eq3);
    let limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
    let before = TrackEffectRef::Builtin(limiter.uid);
    track.effects.extend([eq, limiter]);
    let installed = super::plugin_param_tests::fixture_insert(PathBuf::from("fixture.clap"));
    track.live_inserts.push(installed);
    studio.project.tracks.push(track);
    studio.project.ensure_insert_uids();
    let plugin_uid = studio.project.tracks[0].live_inserts[0].uid;
    let selection = EditorSelection::default();
    studio.history = ProjectHistory::new(&studio.project);
    studio
        .history
        .observe(&mut studio.project, selection.clone(), false);
    // First move the delayed plug-in before the limiter through the same
    // Library class-selection path as an actual asynchronous drop.
    studio.selected_track = Some(1);
    let bundle = PathBuf::from("second.clap");
    studio.plugin_catalog.select(bundle.clone());
    studio.plugin_catalog.set_classes(vec![
        PluginClass::parse("format=clap\tid=fx\tname=FX\tfeatures=audio-effect").unwrap(),
    ]);
    studio.apply_library_drop_at(
        Some(1),
        LibraryItem::Plugin(bundle),
        DeviceInsertPosition::Effect(Some(before)),
    );
    let inserted_uid = studio.project.tracks[0].live_inserts[1].uid;
    studio
        .history
        .observe(&mut studio.project, selection.clone(), false);
    // Now insert a built-in FILTER between the new plug-in and limiter.
    studio.apply_library_drop_at(
        Some(1),
        LibraryItem::Effect(BuiltinEffectKind::Filter),
        DeviceInsertPosition::Effect(Some(before)),
    );
    studio
        .history
        .observe(&mut studio.project, selection, false);
    let track = &studio.project.tracks[0];
    let sequence = [
        TrackEffectRef::Builtin(track.effects[0].uid),
        TrackEffectRef::Plugin(inserted_uid),
        TrackEffectRef::Builtin(track.effects[2].uid),
        before,
        TrackEffectRef::Plugin(plugin_uid),
    ];
    assert_eq!(track.resolved_device_chain().effects, sequence);
    assert_eq!(
        channel_cards(track),
        [
            ChannelCard::Input,
            ChannelCard::Effect(0),
            ChannelCard::Plugin(1),
            ChannelCard::Effect(2),
            ChannelCard::Effect(1),
            ChannelCard::Plugin(0)
        ]
    );
    let bytes = daw_core::project_to_json(&studio.project, false).unwrap();
    let reopened = daw_core::load_project_bytes(&bytes).unwrap();
    assert_eq!(
        reopened.project.tracks[0].resolved_device_chain().effects,
        sequence
    );
    studio.history_step(false);
    assert_eq!(
        studio.project.tracks[0].resolved_device_chain().effects,
        [sequence[0], sequence[1], sequence[3], sequence[4]]
    );
    studio.history_step(true);
    assert_eq!(
        studio.project.tracks[0].resolved_device_chain().effects,
        sequence
    );
}

#[test]
fn native_drop_on_end_gap_stays_after_a_legacy_external_effect() {
    let mut studio = Studio::with_sample_rate(48_000);
    let mut track = Track::new(1, "Channel", TrackKind::Audio);
    let mut clap = super::plugin_param_tests::fixture_insert("fixture.clap".into());
    clap.uid = 42;
    track.live_inserts.push(clap);
    studio.project.tracks = vec![track];
    studio.history = ProjectHistory::new(&studio.project);

    studio.apply_library_drop_at(
        Some(1),
        LibraryItem::Effect(BuiltinEffectKind::Utility),
        DeviceInsertPosition::Effect(None),
    );
    let track = &studio.project.tracks[0];
    let expected = [
        TrackEffectRef::Plugin(42),
        TrackEffectRef::Builtin(track.effects[0].uid),
    ];
    assert_eq!(track.resolved_device_chain().effects, expected);
    assert_eq!(
        channel_cards(track),
        [
            ChannelCard::Input,
            ChannelCard::Plugin(0),
            ChannelCard::Effect(0)
        ]
    );

    let bytes = daw_core::project_to_json(&studio.project, false).unwrap();
    let reopened = daw_core::load_project_bytes(&bytes).unwrap();
    assert_eq!(
        reopened.project.tracks[0].resolved_device_chain().effects,
        expected
    );
    studio
        .history
        .observe(&mut studio.project, EditorSelection::default(), false);
    studio.history_step(false);
    assert_eq!(
        studio.project.tracks[0].resolved_device_chain().effects,
        [TrackEffectRef::Plugin(42)]
    );
}

#[test]
fn moving_mixed_chain_cards_preserves_identity_and_undoes_in_one_step() {
    let mut studio = Studio::with_sample_rate(48_000);
    let mut track = Track::new(1, "Channel", TrackKind::Audio);
    let effect = BuiltinEffect::new(BuiltinEffectKind::Eq3);
    let native = TrackEffectRef::Builtin(effect.uid);
    track.effects.push(effect);
    let mut clap = super::plugin_param_tests::fixture_insert("fixture.clap".into());
    clap.uid = 42;
    let mut lv2 = super::plugin_param_tests::fixture_insert("fixture.lv2".into());
    lv2.uid = 43;
    lv2.enabled = false;
    track.live_inserts.extend([clap, lv2]);
    studio.project.tracks = vec![track];
    studio.history = ProjectHistory::new(&studio.project);
    let clap = TrackEffectRef::Plugin(42);
    let lv2 = TrackEffectRef::Plugin(43);
    assert!(studio.move_channel_effect(1, lv2, Some(native)));
    assert!(!studio.move_channel_effect(1, lv2, Some(native)));
    assert!(!studio.move_channel_effect(1, clap, Some(TrackEffectRef::Builtin(0))));
    studio
        .history
        .observe(&mut studio.project, EditorSelection::default(), false);

    let track = &studio.project.tracks[0];
    assert_eq!(track.resolved_device_chain().effects, [lv2, native, clap]);
    assert_eq!(
        channel_cards(track),
        [
            ChannelCard::Input,
            ChannelCard::Plugin(1),
            ChannelCard::Effect(0),
            ChannelCard::Plugin(0)
        ]
    );
    assert!(!track.live_inserts[1].enabled);
    let bytes = daw_core::project_to_json(&studio.project, false).unwrap();
    let reopened = daw_core::load_project_bytes(&bytes).unwrap();
    assert_eq!(
        reopened.project.tracks[0].resolved_device_chain().effects,
        [lv2, native, clap]
    );
    studio.history_step(false);
    assert_eq!(
        studio.project.tracks[0].resolved_device_chain().effects,
        [native, clap, lv2]
    );
}

#[test]
fn picker_effect_preserves_a_native_instrument_and_external_instrument_removal_preserves_its_effect()
 {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks.clear();
    let mut track = Track::new(1, "Native MIDI", TrackKind::Midi);
    track.instrument = Some(BuiltinInstrument::new(daw_core::SYN1_BANK, "Init"));
    studio.project.tracks.push(track);
    studio.selected_track = Some(1);
    let bundle = PathBuf::from("test.clap");
    studio.plugin_catalog.select(bundle.clone());
    studio.plugin_catalog.set_classes(vec![
        PluginClass::parse("format=clap\tid=effect\tname=FX\tfeatures=audio-effect").unwrap(),
    ]);
    studio.request_plugin_insert(bundle.clone());
    let track = &studio.project.tracks[0];
    assert!(track.instrument.is_some());
    assert_eq!(track.live_instrument_index(), None);
    assert_eq!(
        channel_cards(track),
        [ChannelCard::Instrument, ChannelCard::Plugin(0)]
    );
    let effect_uid = track.live_inserts[0].uid;
    studio.plugin_catalog.set_classes(vec![
        PluginClass::parse("format=clap\tid=instrument\tname=Synth\tfeatures=instrument").unwrap(),
    ]);
    studio.request_plugin_insert(bundle);
    let track = &mut studio.project.tracks[0];
    assert_eq!(track.live_instrument_index(), Some(1));
    assert_eq!(
        channel_cards(track),
        [ChannelCard::PluginInstrument(1), ChannelCard::Plugin(0)]
    );
    track.remove_live_insert(1);
    assert_eq!(track.live_instrument_index(), None);
    assert_eq!(track.live_inserts[0].uid, effect_uid);
    assert_eq!(
        channel_cards(track),
        [ChannelCard::Instrument, ChannelCard::Plugin(0)]
    );
}

#[test]
#[ignore = "requires the isolated CLAP worker and fixture binaries from the workspace tests"]
fn compiled_mixed_rack_orders_plugin_and_filter_in_playback_and_export() {
    super::plugin_param_tests::with_fixture(|bundle| {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        let mut track = Track::new(1, "High-pass DC", TrackKind::Audio);
        let mut filter = BuiltinEffect::new(BuiltinEffectKind::Filter);
        filter.beat.filter_mode = daw_core::FilterMode::HighPass;
        filter.beat.cutoff_hz = 1_000.0;
        let built_in = TrackEffectRef::Builtin(filter.uid);
        track.effects.push(filter);
        let mut plugin = super::plugin_param_tests::fixture_insert(bundle);
        plugin.uid = 42;
        let live = TrackEffectRef::Plugin(plugin.uid);
        track.live_inserts.push(plugin);
        studio.project.tracks.push(track);
        for mode in [PluginGraphMode::Offline, PluginGraphMode::Realtime] {
            for order in [[built_in, live], [live, built_in]] {
                studio.project.tracks[0].device_chain = Some(daw_core::TrackDeviceChain {
                    instrument: None,
                    instrument_rack: None,
                    effects: order.into(),
                });
                let mut graph = studio.compiled_graph_with_plugins(mode, false).unwrap();
                graph.plugin_param(Studio::live_audio_bus_node(1).unwrap(), 42, 7, 0.75, 0);
                let mut peak = 0.0_f32;
                for block in 0..64 {
                    for sample in 0..128 {
                        let frame = graph.render_frame(block * 128 + sample);
                        if block >= 48 {
                            peak = peak.max(frame.left.abs());
                        }
                    }
                    if mode == PluginGraphMode::Realtime {
                        std::thread::sleep(Duration::from_micros(2_667));
                    }
                }
                let path = if mode == PluginGraphMode::Realtime {
                    "Playback"
                } else {
                    "Export"
                };
                eprintln!("{path} order {order:?}: settled peak {peak}");
                if order[0] == built_in {
                    assert!(peak > 0.05, "plug-in after high-pass produces DC");
                } else {
                    assert!(peak < 1e-4, "high-pass after plug-in removes DC");
                }
            }
        }

        // Keep the worker alive while moving its stage across the native
        // filter in a real graph swap. The adopted bridge must use the
        // new order as well as retain its PID and parameter state.
        studio.project.tracks[0]
            .device_chain
            .as_mut()
            .unwrap()
            .effects = vec![built_in, live];
        let mut first = studio
            .compiled_graph_with_plugins(PluginGraphMode::Realtime, false)
            .unwrap();
        let node = Studio::live_audio_bus_node(1).unwrap();
        first.plugin_param(node, 42, 7, 0.75, 0);
        let first_pid = studio
            .live_plugin_runtimes
            .values()
            .next()
            .unwrap()
            .pid
            .load(Ordering::Relaxed);
        let (mut controller, mut engine) = daw_engine::create_engine(first);
        controller.immediate(EngineCommand::Play).unwrap();
        let mut settle = || {
            let mut peak = 0.0_f32;
            for block in 0..64 {
                let mut output = [0.0_f32; 256];
                engine.process_interleaved(&mut output, 2);
                if block >= 48 {
                    peak = output
                        .iter()
                        .fold(peak, |maximum, sample| maximum.max(sample.abs()));
                }
                std::thread::sleep(Duration::from_micros(2_667));
            }
            peak
        };
        assert!(
            settle() > 0.05,
            "the worker has a settled, nonzero output before the edit"
        );
        studio.project.tracks[0]
            .device_chain
            .as_mut()
            .unwrap()
            .effects = vec![live, built_in];
        let next = studio
            .compiled_graph_with_plugins(PluginGraphMode::Realtime, true)
            .unwrap();
        assert!(controller.replace_graph_live(next, 1).is_ok());
        assert!(
            settle() < 1e-4,
            "the adopted worker was reordered before the filter"
        );
        assert_eq!(
            studio
                .live_plugin_runtimes
                .values()
                .next()
                .unwrap()
                .pid
                .load(Ordering::Relaxed),
            first_pid
        );
    });
}
