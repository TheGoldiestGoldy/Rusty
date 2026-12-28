// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn studio_with_tracks() -> (Studio, u64, u64) {
    let ctx = eg_test_context();
    let creation = eframe::CreationContext::_new_kittest(ctx);
    let mut studio = Studio::new(&creation, None);
    studio.project.tracks.clear();
    studio.add_audio_track();
    let audio = studio.selected_track.unwrap();
    studio.add_midi_track();
    let midi = studio.selected_track.unwrap();
    (studio, audio, midi)
}

fn class(id: &str, instrument: bool) -> PluginClass {
    PluginClass {
        id: id.into(),
        name: format!("{id} name"),
        vendor: "Vendor".into(),
        version: "1.0".into(),
        category: if instrument {
            "instrument"
        } else {
            "audio-effect"
        }
        .into(),
    }
}

fn start_session_capture(studio: &mut Studio) {
    studio.view = View::Session;
    studio.playback_view = View::Session;
    let (control, _) = daw_engine::create_engine(studio.compiled_graph().unwrap());
    studio.playing = true;
    studio.dirty = false;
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

fn assert_capture_unchanged(studio: &Studio, before: &[u8]) {
    assert!(
        studio.project.tracks[0].live_inserts.is_empty(),
        "insert committed during capture, restart error: {:?}",
        studio.error
    );
    assert_eq!(
        daw_core::project_to_json(&studio.project, false).unwrap(),
        before
    );
    assert!(!studio.dirty && studio.error.is_none());
    assert!(studio.playing && studio.session_performance.is_some());
    assert!(
        studio.plugin_windows.pending_insert.is_none()
            && studio.plugin_windows.class_choice.is_none()
    );
    assert!(
        studio.status.contains("finish the take"),
        "{}",
        studio.status
    );
}

#[test]
fn end_gap_only_offers_effect_classes_on_a_midi_track() {
    let mut studio = Studio::with_sample_rate(48_000);
    let mut track = Track::new(1, "MIDI", TrackKind::Midi);
    track.instrument = Some(BuiltinInstrument::new(daw_core::SYN1_BANK, "Init"));
    studio.project.tracks = vec![track];
    studio.selected_track = Some(1);
    let bundle = PathBuf::from("mixed.clap");
    studio.plugin_catalog.select(bundle.clone());
    studio.plugin_catalog.set_classes(
        [
            "format=clap\tid=synth\tname=Synth\tfeatures=instrument",
            "format=clap\tid=fx\tname=FX\tfeatures=audio-effect",
        ]
        .into_iter()
        .map(|class| PluginClass::parse(class).unwrap())
        .collect(),
    );
    studio.apply_library_drop_at(
        Some(1),
        LibraryItem::Plugin(bundle),
        DeviceInsertPosition::Effect(None),
    );
    let track = &studio.project.tracks[0];
    assert!(studio.plugin_windows.class_choice.is_none());
    assert_eq!(track.live_instrument_index(), None);
    assert_eq!(track.live_inserts[0].class_id, "fx");
    assert_eq!(
        channel_cards(track),
        [ChannelCard::Instrument, ChannelCard::Plugin(0)]
    );
}

#[test]
fn lv2_capture_rejects_direct_library_drop_before_mutation() {
    let (mut studio, audio, midi) = studio_with_tracks();
    let bundle = PathBuf::from("balance.lv2");
    studio.plugin_catalog.select(bundle.clone());
    studio
        .plugin_catalog
        .set_classes(vec![class("balance", false)]);
    start_session_capture(&mut studio);
    let before = daw_core::project_to_json(&studio.project, false).unwrap();
    studio.apply_library_drop(Some(audio), LibraryItem::Plugin(bundle));
    assert_capture_unchanged(&studio, &before);
    assert_eq!(studio.selected_track, Some(midi));
}

#[test]
fn lv2_capture_rejects_deferred_inspection_before_mutation() {
    let (mut studio, audio, _) = studio_with_tracks();
    let bundle = PathBuf::from("balance.lv2");
    let (sender, receiver) = mpsc::channel();
    studio.plugin_catalog.scan_started(bundle.clone(), receiver);
    studio.apply_library_drop(Some(audio), LibraryItem::Plugin(bundle));
    assert!(studio.plugin_windows.pending_insert.is_some());
    start_session_capture(&mut studio);
    let before = daw_core::project_to_json(&studio.project, false).unwrap();
    sender.send(Ok(vec![class("balance", false)])).unwrap();
    studio.poll_plugin_scan();
    assert_capture_unchanged(&studio, &before);
    studio.session_performance = None;
    studio.playing = false;
    studio.finish_pending_plugin_insert();
    assert!(studio.project.tracks[0].live_inserts.is_empty());
    studio.request_plugin_insert("balance.lv2".into());
    assert_eq!(studio.project.tracks[0].live_inserts.len(), 1);
}

#[test]
fn lv2_capture_blocks_picker_requests_and_deferred_class_choices() {
    let (mut studio, audio, _) = studio_with_tracks();
    let bundle = PathBuf::from("suite.lv2");
    let (sender, receiver) = mpsc::channel();
    studio.plugin_catalog.scan_started(bundle.clone(), receiver);
    studio.apply_library_drop(Some(audio), LibraryItem::Plugin(bundle.clone()));
    start_session_capture(&mut studio);
    let before = daw_core::project_to_json(&studio.project, false).unwrap();
    sender
        .send(Ok(vec![class("one", false), class("two", false)]))
        .unwrap();
    studio.poll_plugin_scan();
    assert_capture_unchanged(&studio, &before);
    studio.request_plugin_insert(bundle);
    assert_capture_unchanged(&studio, &before);
}

#[test]
fn lv2_capture_rejects_class_confirmation_after_record_starts() {
    let (mut studio, audio, _) = studio_with_tracks();
    let bundle = PathBuf::from("suite.lv2");
    studio.plugin_catalog.select(bundle.clone());
    studio
        .plugin_catalog
        .set_classes(vec![class("one", false), class("two", false)]);
    studio.apply_library_drop(Some(audio), LibraryItem::Plugin(bundle.clone()));
    let target = studio.plugin_windows.class_choice.take().unwrap();
    start_session_capture(&mut studio);
    let before = daw_core::project_to_json(&studio.project, false).unwrap();
    studio.insert_plugin_class(target, bundle, &class("two", false));
    assert_capture_unchanged(&studio, &before);
}

#[test]
fn lv2_queued_disabled_bundle_reports_recovery_and_allows_retry() {
    let (mut studio, audio, _) = studio_with_tracks();
    let bundle = PathBuf::from("balance.lv2");
    let (sender, receiver) = mpsc::channel();
    studio
        .plugin_catalog
        .scan_started("earlier.clap".into(), receiver);
    studio.apply_library_drop(Some(audio), LibraryItem::Plugin(bundle.clone()));
    assert!(studio.plugin_windows.pending_insert.is_some());
    studio.plugin_manager.disabled.insert(bundle.clone());
    sender.send(Ok(vec![class("earlier", false)])).unwrap();
    studio.poll_plugin_scan();
    assert!(studio.plugin_windows.pending_insert.is_none() && !studio.plugin_catalog.scanning());
    assert!(studio.project.tracks[0].live_inserts.is_empty());
    assert_eq!(
        studio.plugin_catalog.scan_error(),
        Some("disabled in plug-in manager")
    );
    assert!(
        studio.status.contains("disabled") && studio.status.contains("recover"),
        "{}",
        studio.status
    );
    studio.plugin_manager.disabled.remove(&bundle);
    let (sender, receiver) = mpsc::channel();
    studio.plugin_catalog.scan_started(bundle.clone(), receiver);
    studio.request_plugin_insert(bundle);
    sender.send(Ok(vec![class("balance", false)])).unwrap();
    studio.poll_plugin_scan();
    assert_eq!(studio.project.tracks[0].live_inserts.len(), 1);
}

#[test]
fn lv2_project_install_dismisses_picker_even_with_matching_rack_ids() {
    let (mut studio, audio, _) = studio_with_tracks();
    let rack_uid = studio
        .project
        .insert_rack_preset(
            audio,
            &DeviceRack {
                uid: 10,
                kind: RackKind::Audio,
                selector: 0,
                chains: vec![RackChain::new(11)],
                macros: Default::default(),
            },
        )
        .unwrap();
    let chain = studio.project.tracks[0].racks[0].chains[0].uid;
    studio
        .apply_rack_edit(
            audio,
            rack_uid,
            RackEdit::ChoosePlugin {
                chain,
                instrument: false,
            },
        )
        .unwrap();
    let target = studio.plugin_windows.picker_rack.unwrap();
    assert!(studio.plugin_windows.picker);
    let copy = studio.project.clone();
    studio.install_project("copy.rusty".into(), copy, HashMap::new(), Vec::new());
    assert!(
        target
            .rack
            .unwrap()
            .chain(&studio.project.tracks[0])
            .is_some()
    );
    assert!(!studio.plugin_windows.picker && studio.plugin_windows.picker_rack.is_none());
}

#[test]
fn ordinary_lv2_library_drop_inserts_one_effect_card() {
    let (mut studio, audio, _) = studio_with_tracks();
    let bundle = PathBuf::from("balance.lv2");
    studio.plugin_catalog.select(bundle.clone());
    studio
        .plugin_catalog
        .set_classes(vec![class("balance", false), class("synth", true)]);
    studio.apply_library_drop(Some(audio), LibraryItem::Plugin(bundle));
    let track = &studio.project.tracks[0];
    assert_eq!(
        channel_cards(track),
        [ChannelCard::Input, ChannelCard::Plugin(0)],
        "{}",
        studio.status
    );
    assert_eq!(track.live_inserts[0].class_id, "balance");
    assert_eq!(studio.detail, Detail::Channel);
}

#[test]
fn lv2_inspection_keeps_the_drop_track_and_gap_and_consumes_one_request() {
    let (mut studio, audio, midi) = studio_with_tracks();
    let eq = BuiltinEffect::new(BuiltinEffectKind::Eq3);
    let before = TrackEffectRef::Builtin(eq.uid);
    studio.project.track_mut(audio).unwrap().effects.push(eq);
    let bundle = PathBuf::from("balance.lv2");
    let (sender, receiver) = mpsc::channel();
    studio.plugin_catalog.scan_started(bundle.clone(), receiver);
    studio.apply_library_drop_at(
        Some(audio),
        LibraryItem::Plugin(bundle),
        DeviceInsertPosition::Effect(Some(before)),
    );
    studio.selected_track = Some(midi);
    sender.send(Ok(vec![class("balance", false)])).unwrap();
    studio.poll_plugin_scan();
    studio.finish_pending_plugin_insert();
    let track = &studio.project.tracks[0];
    assert_eq!(
        channel_cards(track),
        [
            ChannelCard::Input,
            ChannelCard::Plugin(0),
            ChannelCard::Effect(0)
        ]
    );
    assert_eq!(studio.selected_track, Some(midi));
    assert!(studio.project.tracks[1].live_inserts.is_empty());
}

#[test]
fn lv2_inspection_reports_deleted_target_and_failed_scan_without_redirecting() {
    let (mut studio, audio, midi) = studio_with_tracks();
    let bundle = PathBuf::from("suite.lv2");
    let (sender, receiver) = mpsc::channel();
    studio.plugin_catalog.scan_started(bundle.clone(), receiver);
    studio.apply_library_drop(Some(audio), LibraryItem::Plugin(bundle.clone()));
    studio.project.tracks.retain(|t| t.id != audio);
    studio.selected_track = Some(midi);
    sender.send(Ok(vec![class("effect", false)])).unwrap();
    studio.poll_plugin_scan();
    assert!(studio.status.contains("track no longer exists"));
    assert!(studio.plugin_windows.pending_insert.is_none());

    let (sender, receiver) = mpsc::channel();
    studio.plugin_catalog.scan_started(bundle.clone(), receiver);
    studio.request_plugin_insert(bundle.clone());
    sender
        .send(Err(PluginScanFailure::error("broken fixture")))
        .unwrap();
    studio.poll_plugin_scan();
    assert!(studio.status.contains("broken fixture"));
    assert!(studio.plugin_windows.pending_insert.is_none());
    assert!(studio.plugin_windows.class_choice.is_none());
    assert!(studio.project.tracks[0].live_inserts.is_empty());

    let (sender, receiver) = mpsc::channel();
    studio.plugin_catalog.scan_started(bundle.clone(), receiver);
    studio.request_plugin_insert(bundle);
    sender
        .send(Ok(vec![class("one", false), class("two", false)]))
        .unwrap();
    studio.poll_plugin_scan();
    assert_eq!(
        studio.plugin_windows.class_choice,
        Some(PluginInsertTarget::on_track(midi))
    );
    assert!(studio.project.tracks[0].live_inserts.is_empty());
}

#[test]
fn lv2_class_choice_rechecks_anchor_and_bundle_policy() {
    let (mut studio, audio, _) = studio_with_tracks();
    let eq = BuiltinEffect::new(BuiltinEffectKind::Eq3);
    let before = TrackEffectRef::Builtin(eq.uid);
    studio.project.track_mut(audio).unwrap().effects.push(eq);
    let bundle = PathBuf::from("suite.lv2");
    studio.plugin_catalog.select(bundle.clone());
    studio
        .plugin_catalog
        .set_classes(vec![class("one", false), class("two", false)]);
    studio.apply_library_drop_at(
        Some(audio),
        LibraryItem::Plugin(bundle.clone()),
        DeviceInsertPosition::Effect(Some(before)),
    );
    let target = studio.plugin_windows.class_choice.take().unwrap();
    studio.project.track_mut(audio).unwrap().effects.clear();
    studio.insert_plugin_class(target, bundle.clone(), &class("two", false));
    assert!(studio.status.contains("target card"));
    studio.plugin_manager.disabled.insert(bundle.clone());
    studio.request_plugin_insert(bundle);
    assert!(studio.status.contains("disabled"));
    assert!(studio.project.tracks[0].live_inserts.is_empty());
}

#[test]
fn a_single_fitting_class_is_inserted_directly() {
    let (mut studio, audio, _) = studio_with_tracks();
    studio.selected_track = Some(audio);
    let bundle = PathBuf::from("/usr/lib/clap/Comp.clap");
    studio.plugin_catalog.select(bundle.clone());
    studio
        .plugin_catalog
        .set_classes(vec![class("org.comp", false), class("org.synth", true)]);
    studio.request_plugin_insert(bundle.clone());
    let insert = studio
        .project
        .tracks
        .iter()
        .find(|t| t.id == audio)
        .unwrap()
        .live_clap()
        .cloned()
        .expect("inserted in one click");
    assert_eq!(insert.bundle, bundle);
    assert_eq!(insert.class_id, "org.comp");
    assert!(studio.plugin_windows.class_choice.is_none());
}

#[test]
fn audio_tracks_chain_plugins_in_order_and_midi_tracks_keep_one_instrument() {
    let (mut studio, audio, midi) = studio_with_tracks();
    for (name, class_id) in [("A", "org.a"), ("B", "org.b")] {
        studio.insert_plugin_class(
            PluginInsertTarget::on_track(audio),
            PathBuf::from(format!("/usr/lib/clap/{name}.clap")),
            &class(class_id, false),
        );
    }
    let ids: Vec<_> = studio
        .project
        .tracks
        .iter()
        .find(|t| t.id == audio)
        .unwrap()
        .live_inserts
        .iter()
        .map(|i| i.class_id.clone())
        .collect();
    assert_eq!(ids, ["org.a", "org.b"]);
    for class_id in ["org.s1", "org.s2"] {
        studio.insert_plugin_class(
            PluginInsertTarget::on_track(midi),
            PathBuf::from("/usr/lib/clap/S.clap"),
            &class(class_id, true),
        );
    }
    let synth = studio.project.tracks.iter().find(|t| t.id == midi).unwrap();
    assert_eq!(
        synth.live_inserts.len(),
        1,
        "a second instrument replaces the first"
    );
    assert_eq!(synth.live_inserts[0].class_id, "org.s2");
}

#[test]
fn several_fitting_classes_ask_which_one() {
    let (mut studio, _, midi) = studio_with_tracks();
    studio.selected_track = Some(midi);
    let bundle = PathBuf::from("/usr/lib/clap/Suite.clap");
    studio.plugin_catalog.select(bundle.clone());
    studio
        .plugin_catalog
        .set_classes(vec![class("org.a", true), class("org.b", true)]);
    studio.request_plugin_insert(bundle);
    assert_eq!(
        studio.plugin_windows.class_choice,
        Some(PluginInsertTarget::on_track(midi))
    );
    assert!(
        studio
            .project
            .tracks
            .iter()
            .find(|t| t.id == midi)
            .unwrap()
            .live_inserts
            .is_empty()
    );
}

#[test]
fn inspection_result_completes_a_pending_insert() {
    let (mut studio, audio, _) = studio_with_tracks();
    studio.selected_track = Some(audio);
    let bundle = PathBuf::from("/usr/lib/clap/Delay.clap");
    let (sender, receiver) = mpsc::channel();
    studio.plugin_catalog.select(bundle.clone());
    studio.plugin_catalog.scan_started(bundle.clone(), receiver);
    studio.plugin_windows.pending_insert = Some(PluginInsertTarget::on_track(audio));
    sender.send(Ok(vec![class("org.delay", false)])).unwrap();
    studio.poll_plugin_scan();
    let insert = studio
        .project
        .tracks
        .iter()
        .find(|t| t.id == audio)
        .unwrap()
        .live_clap()
        .cloned()
        .expect("inserted once inspection finished");
    assert_eq!(insert.class_id, "org.delay");
}

/// A bundle can hold hundreds of parts; the chooser has to stay on screen and
/// find one by name.
#[test]
fn a_bundle_of_hundreds_is_searched_in_the_class_window() {
    let (mut studio, audio, _) = studio_with_tracks();
    let bundle = PathBuf::from("many.vst3");
    studio.plugin_catalog.select(bundle.clone());
    studio.plugin_catalog.set_classes(
        (0..199)
            .map(|index| {
                PluginClass::parse(&format!(
                    "format=vst3\tuid={index:032X}\tname=Part {index}\tcategory=Fx"
                ))
                .unwrap()
            })
            .collect(),
    );
    studio.apply_library_drop_at(
        Some(audio),
        LibraryItem::Plugin(bundle),
        DeviceInsertPosition::Auto,
    );
    assert!(studio.plugin_windows.class_choice.is_some());

    let ctx = eg_test_context();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100.0, 700.0));
    let frame = |studio: &mut Studio, events: Vec<egui::Event>| {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| studio.plugin_windows_ui(ctx),
        );
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text)
                    if clipped.clip_rect.intersects(text.visual_bounding_rect()) =>
                {
                    Some((text.galley.text().to_owned(), text.visual_bounding_rect()))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut shown = Vec::new();
    for _ in 0..3 {
        shown = frame(&mut studio, Vec::new());
    }
    assert!(shown.iter().any(|(text, _)| text == "Part 0"), "{shown:?}");
    assert!(
        shown.iter().all(|(_, rect)| screen.contains_rect(*rect)),
        "the list scrolls instead of leaving the screen: {shown:?}"
    );

    shown = frame(&mut studio, vec![egui::Event::Text("part 187".into())]);
    for _ in 0..2 {
        shown = frame(&mut studio, Vec::new());
    }
    let rows: Vec<_> = shown
        .iter()
        .filter(|(text, _)| text.starts_with("Part "))
        .collect();
    assert_eq!(rows.len(), 1, "{shown:?}");
    let at = rows[0].1.center();
    let click = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&mut studio, vec![egui::Event::PointerMoved(at)]);
    frame(&mut studio, vec![click(true)]);
    frame(&mut studio, vec![click(false)]);

    let inserts = &studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == audio)
        .unwrap()
        .live_inserts;
    assert_eq!(inserts.len(), 1, "{}", studio.status);
    assert_eq!(inserts[0].class_id, format!("{:032X}", 187));
    assert!(studio.plugin_windows.class_choice.is_none());
}
