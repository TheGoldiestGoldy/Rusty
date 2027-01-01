// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn search_frame(
    ctx: &egui::Context,
    studio: &mut Studio,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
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
            events,
            modifiers,
            ..Default::default()
        },
        |ctx| {
            studio.settings_shortcuts(ctx);
            studio.settings_window(ctx);
        },
    )
}

fn search_key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn the_driver_keys_say_that_a_saved_card_silences_other_programs() {
    let says = |output: Option<&str>| {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.backend = Backend::PulseAudio;
        studio.settings.alsa_output = output.map(|id| cpal::DeviceId::new(cpal::HostId::Alsa, id));
        studio.settings.open = true;
        studio.settings.section = SettingsSection::Audio;
        search_frame(&ctx, &mut studio, vec![]);
        let shown = search_frame(&ctx, &mut studio, vec![]);
        shown.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::epaint::Shape::Text(text)
                if text.galley.text() == "alsa: other programs go silent while it is on.")
        })
    };
    assert!(says(Some("sysdefault:CARD=A6,DEV=0")));
    // ALSA's own default goes through the sound server and takes no card.
    assert!(!says(None));
}

#[cfg(feature = "native-pipewire")]
#[test]
fn opening_audio_settings_leaves_server_managed_pipewire_unchanged() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.backend = Backend::PipeWire;
    studio.pipewire.fixed_quantum = false;
    studio.settings.open = true;
    studio.settings.section = SettingsSection::Audio;
    let dir = temp_config("pipewire-auto");
    studio.settings.config_dir = Some(dir.clone());
    let generation = studio.audio_reconfig_generation;
    search_frame(&ctx, &mut studio, vec![]);
    search_frame(&ctx, &mut studio, vec![]);
    assert!(!studio.pipewire.fixed_quantum);
    assert_eq!(studio.audio_reconfig_generation, generation);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn help_keys_focus_search_and_enter_jumps_to_buffer() {
    for (key, modifiers) in [
        (egui::Key::F1, egui::Modifiers::NONE),
        (
            egui::Key::Slash,
            egui::Modifiers {
                ctrl: true,
                command: true,
                ..Default::default()
            },
        ),
    ] {
        let ctx = egui::Context::default();
        install_ember_grid_fonts(&ctx);
        let mut studio = Studio::with_sample_rate(48_000);
        studio.settings.section = SettingsSection::General;
        search_frame(&ctx, &mut studio, vec![search_key(key, modifiers)]);
        search_frame(&ctx, &mut studio, vec![]);
        search_frame(&ctx, &mut studio, vec![egui::Event::Text("buffer".into())]);
        assert_eq!(studio.settings.query, "buffer");
        search_frame(
            &ctx,
            &mut studio,
            vec![search_key(egui::Key::Enter, egui::Modifiers::NONE)],
        );
        assert_eq!(studio.settings.section, SettingsSection::Audio);
        assert!(studio.settings.query.is_empty());
        search_frame(&ctx, &mut studio, vec![]);
        assert!(matches!(
            studio.settings.highlight,
            Some(("buffer size", Some(_)))
        ));
    }
}

#[test]
fn clicking_a_setting_result_switches_pages_and_flashes_the_control() {
    let ctx = egui::Context::default();
    install_ember_grid_fonts(&ctx);
    let mut studio = Studio::with_sample_rate(48_000);
    search_frame(
        &ctx,
        &mut studio,
        vec![search_key(egui::Key::F1, egui::Modifiers::NONE)],
    );
    search_frame(&ctx, &mut studio, vec![]);
    search_frame(
        &ctx,
        &mut studio,
        vec![egui::Event::Text("autosave keep".into())],
    );
    let output = search_frame(&ctx, &mut studio, vec![]);
    let link = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == "jump to setting" => {
                Some(text.pos + text.galley.rect.center().to_vec2())
            }
            _ => None,
        })
        .expect("setting result link");
    let button = |pressed| egui::Event::PointerButton {
        pos: link,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    search_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(link)]);
    search_frame(&ctx, &mut studio, vec![button(true)]);
    search_frame(&ctx, &mut studio, vec![button(false)]);
    assert_eq!(studio.settings.section, SettingsSection::General);
    search_frame(&ctx, &mut studio, vec![]);
    assert!(matches!(
        studio.settings.highlight,
        Some(("autosave keep", Some(_)))
    ));
}

fn temp_config(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rustie-settings-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn press(ctx: &egui::Context, studio: &mut Studio, key: egui::Key, modifiers: egui::Modifiers) {
    let _ = ctx.run(
        egui::RawInput {
            modifiers,
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        },
        |ctx| studio.settings_shortcuts(ctx),
    );
}

#[test]
fn settings_opens_from_key_shortcut_and_f3_opens_devices_section() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    assert!(!studio.settings.open);
    let ctrl = egui::Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };
    press(&ctx, &mut studio, egui::Key::Comma, ctrl);
    assert!(studio.settings.open, "Ctrl+, opens Settings");
    assert_eq!(studio.settings.section, SettingsSection::Audio);
    press(&ctx, &mut studio, egui::Key::Comma, ctrl);
    assert!(!studio.settings.open, "Ctrl+, again closes it");
    press(&ctx, &mut studio, egui::Key::F3, egui::Modifiers::NONE);
    assert!(studio.settings.open);
    assert_eq!(
        studio.settings.section,
        SettingsSection::Devices,
        "F3 opens the DEVICES section"
    );
    assert!(
        !studio.show_devices,
        "the device editor window stays closed"
    );
    // The top-bar key toggles the window too.
    studio.toggle_settings(None);
    assert!(!studio.settings.open);
    // The window renders every section without panicking.
    studio.settings.open = true;
    for section in SettingsSection::ALL {
        studio.settings.section = section;
        let _ = ctx.run(egui::RawInput::default(), |ctx| studio.settings_window(ctx));
    }
    assert!(studio.settings.open);
}

#[test]
fn user_plugin_folder_is_added_persisted_and_scanned() {
    let config = temp_config("plugins");
    let folder = config.join("My Plugins");
    fs::create_dir_all(folder.join("Vendor/Mine.clap")).unwrap();
    fs::write(folder.join("Other.vst3"), b"").unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.sample_roots.clear();
    studio.settings.config_dir = Some(config.clone());
    studio.add_plugin_folder(folder.clone());
    assert!(
        studio
            .plugin_catalog
            .paths()
            .contains(&folder.join("Vendor/Mine.clap")),
        "{:?}",
        studio.plugin_catalog.paths()
    );
    assert!(
        studio
            .plugin_catalog
            .paths()
            .contains(&folder.join("Other.vst3"))
    );
    let roots = plugin_scan_roots(&studio.settings.plugin_folders);
    assert!(roots.iter().any(|root| root.user && root.path == folder));
    assert!(roots.iter().any(|root| !root.user), "built-in folders stay");
    // Persisted, and a fresh start scans it again.
    let reloaded = AppSettings::load(Some(config.clone()));
    assert_eq!(reloaded.plugin_folders, vec![folder.clone()]);
    let mut fresh = Studio::with_sample_rate(48_000);
    fresh.sample_roots.clear();
    fresh.settings = reloaded;
    fresh.refresh_library();
    assert!(
        fresh
            .plugin_catalog
            .paths()
            .contains(&folder.join("Other.vst3"))
    );
    // Adding it twice keeps one entry; removing stops scanning it.
    fresh.add_plugin_folder(folder.clone());
    assert_eq!(fresh.settings.plugin_folders.len(), 1);
    fresh.remove_plugin_folder(&folder);
    assert!(
        !fresh
            .plugin_catalog
            .paths()
            .iter()
            .any(|path| path.starts_with(&folder))
    );
    assert!(
        AppSettings::load(Some(config.clone()))
            .plugin_folders
            .is_empty()
    );
    fs::remove_dir_all(config).unwrap();
}

#[test]
fn plugin_roots_are_shared_and_deduplicated() {
    let home = Path::new("/home/test");
    let user = vec![
        PathBuf::from("/home/test/.clap"),
        PathBuf::from("/opt/plugins"),
    ];
    let roots = plugin_scan_roots_from(Some(home), Some("/x/clap".into()), &user);
    assert_eq!(
        roots
            .iter()
            .filter(|root| root.path == Path::new("/home/test/.clap"))
            .count(),
        1
    );
    assert!(
        roots
            .iter()
            .any(|root| root.path == Path::new("/x/clap") && !root.user)
    );
    let opt = roots
        .iter()
        .find(|root| root.path == Path::new("/opt/plugins"))
        .unwrap();
    assert!(opt.user);
    assert_eq!(opt.extensions, &PLUGIN_EXTENSIONS);
}

#[test]
fn preferred_sample_rate_is_used_for_the_next_stream() {
    let config = temp_config("rate");
    let mut studio = Studio::with_sample_rate(48_000);
    studio.settings.config_dir = Some(config.clone());
    studio.backend = Backend::PulseAudio;
    studio.audio_health.server_rate = Some(44_100);
    assert_eq!(studio.play_sample_rate(), 44_100, "AUTO follows the server");
    studio.set_preferred_sample_rate(Some(88_200));
    assert_eq!(studio.play_sample_rate(), 88_200);
    assert_eq!(
        studio.driver_config().sample_rate,
        88_200,
        "the next stream opens at the chosen rate"
    );
    assert_eq!(
        AppSettings::load(Some(config.clone())).preferred_sample_rate,
        Some(88_200)
    );
    // ALSA follows a chosen rate too; JACK keeps the server's.
    studio.backend = Backend::Alsa;
    assert!(studio.follows_stream_rate());
    studio.backend = Backend::Jack;
    assert!(studio.follows_stream_rate(), "JACK sets its own rate");
    studio.backend = Backend::PulseAudio;
    studio.set_preferred_sample_rate(None);
    assert_eq!(
        studio.play_sample_rate(),
        44_100,
        "AUTO falls back to the server rate"
    );
    assert_eq!(studio.driver_config().sample_rate, 44_100);
    assert_eq!(
        AppSettings::load(Some(config.clone())).preferred_sample_rate,
        None
    );
    studio.backend = Backend::Alsa;
    assert!(
        !studio.follows_stream_rate(),
        "ALSA on AUTO keeps today's behaviour"
    );
    let (line, warning) = studio.audio_status_line();
    assert!(line.starts_with("IDLE · 44100 HZ"), "{line}");
    assert!(!warning);
    fs::remove_dir_all(config).unwrap();
}

#[test]
fn pinned_alsa_output_preferences_survive_restart_and_auto_clears_the_pin() {
    let config = temp_config("alsa-output");
    let mut studio = Studio::with_sample_rate(48_000);
    studio.backend = Backend::Alsa;
    studio.settings.config_dir = Some(config.clone());
    let id = cpal::DeviceId::new(cpal::HostId::Alsa, "plughw:CARD=A6,DEV=0");
    studio.set_alsa_output(Some(id.clone()));
    assert_eq!(studio.driver_config().device_id.as_ref(), Some(&id));
    assert_eq!(
        AppSettings::load(Some(config.clone())).alsa_output,
        Some(id)
    );
    studio.set_alsa_output(None);
    assert!(
        AppSettings::load(Some(config.clone()))
            .alsa_output
            .is_none()
    );
    fs::remove_dir_all(config).unwrap();
}

#[test]
fn backend_choice_persists() {
    let config = temp_config("backend");
    assert_eq!(load_backend(Some(&config)), None, "nothing saved yet");
    let mut studio = Studio::with_sample_rate(48_000);
    studio.settings.config_dir = Some(config.clone());
    // Another driver replaces every input on purpose.
    let old_input = cpal::DeviceId::new(cpal::HostId::Alsa, "default");
    studio
        .auto_inputs
        .insert(1, (old_input, "ALSA default".into()));
    studio.set_backend(Backend::Jack);
    assert!(studio.auto_inputs.is_empty());
    assert_eq!(studio.backend, Backend::Jack);
    assert_eq!(load_backend(Some(&config)), Some(Backend::Jack));
    studio.set_backend(Backend::Alsa);
    assert_eq!(load_backend(Some(&config)), Some(Backend::Alsa));
    fs::write(config.join("audio-backend"), "nonsense").unwrap();
    assert_eq!(
        load_backend(Some(&config)),
        None,
        "an unknown value is ignored"
    );
    fs::remove_dir_all(config).unwrap();
}

#[test]
fn library_side_pref_round_trips_and_defaults_to_left() {
    let config = temp_config("library-side");
    assert_eq!(load_library_side(None), LibrarySide::Left);
    assert_eq!(
        load_library_side(Some(&config)),
        LibrarySide::Left,
        "missing file means LEFT"
    );
    assert_eq!(
        AppSettings::load(Some(config.clone())).library_side,
        LibrarySide::Left
    );
    let mut studio = Studio::with_sample_rate(48_000);
    studio.settings.config_dir = Some(config.clone());
    studio.set_library_side(LibrarySide::Right);
    assert_eq!(studio.settings.library_side, LibrarySide::Right);
    assert_eq!(
        AppSettings::load(Some(config.clone())).library_side,
        LibrarySide::Right
    );
    studio.set_library_side(LibrarySide::Left);
    assert_eq!(load_library_side(Some(&config)), LibrarySide::Left);
    fs::write(config.join("library-side"), "sideways").unwrap();
    assert_eq!(
        load_library_side(Some(&config)),
        LibrarySide::Left,
        "an unknown value means LEFT"
    );
    fs::remove_dir_all(config).unwrap();
}

#[test]
fn autosave_keep_pref_is_used_by_rotation() {
    let config = temp_config("autosave-keep");
    let mut studio = Studio::with_sample_rate(48_000);
    studio.settings.config_dir = Some(config.clone());
    studio.set_autosave_keep(3);
    studio.set_autosave_keep(7); // not offered: ignored
    assert_eq!(studio.settings.autosave_keep, 3);
    assert_eq!(AppSettings::load(Some(config.clone())).autosave_keep, 3);
    let dir = config.join("autosaves");
    let valid = daw_core::project_to_json(
        &Project::new("Keep", Tempo::from_bpm(120.0).unwrap()),
        false,
    )
    .unwrap();
    for second in 0..6u64 {
        write_autosave(&dir, &valid, 2_000 + second, studio.settings.autosave_keep).unwrap();
    }
    let written: Vec<u64> = list_autosaves(&dir)
        .iter()
        .map(|entry| entry.written)
        .collect();
    assert_eq!(written, vec![2_005, 2_004, 2_003]);
    assert_eq!(AppSettings::load(None).autosave_keep, AUTOSAVE_KEEP_DEFAULT);
    fs::remove_dir_all(config).unwrap();
}

#[test]
fn existing_tutorial_marker_is_left_alone_by_settings() {
    let config = temp_config("guide");
    fs::write(config.join("tutorial-seen"), b"1").unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.settings.config_dir = Some(config.clone());
    studio.open_settings(SettingsSection::General);
    let context = egui::Context::default();
    let _ = context.run(egui::RawInput::default(), |ctx| studio.settings_window(ctx));
    assert_eq!(fs::read(config.join("tutorial-seen")).unwrap(), b"1");
    fs::remove_dir_all(config).unwrap();
}

fn latency_stream_info(negotiated: Option<u32>) -> daw_engine::driver::DriverInfo {
    use daw_engine::driver::BufferSelection;
    daw_engine::driver::DriverInfo {
        backend: "Alsa".into(),
        device: "test".into(),
        device_id: "alsa:test".into(),
        sample_rate: 48_000,
        channels: 2,
        physical_output_channels: 2,
        requested_fixed_buffer_frames: Some(128),
        buffer_selection: BufferSelection::Fixed,
        negotiated_buffer_frames: negotiated,
        jack_buffer_frames_at_open: None,
        jack_route: None,
        rt_scheduling: daw_engine::realtime::PriorityStatus::Unavailable,
        render_workers: 0,
    }
}

#[test]
fn stream_status_labels_prediction_not_round_trip() {
    let telemetry = EngineTelemetry::default();
    telemetry
        .predicted_playback_delay_us
        .store(8100, Ordering::Relaxed);
    telemetry
        .health
        .last_buffer_frames
        .store(256, Ordering::Relaxed);
    telemetry
        .health
        .callback_frames_min
        .store(128, Ordering::Relaxed);
    telemetry
        .health
        .callback_frames_max
        .store(256, Ordering::Relaxed);
    telemetry.health.backend_xruns.store(3, Ordering::Relaxed);
    telemetry.health.timing_gaps.store(4, Ordering::Relaxed);
    let line = stream_status_metrics(&latency_stream_info(Some(256)), &telemetry, 32, false);
    assert!(line.contains("PREDICTED OUTPUT 8.1 MS"), "{line}");
    assert!(line.contains("set 32, asked 128"), "{line}");
    assert!(line.contains("backend 256"), "{line}");
    assert!(line.contains("callback 128-256"), "{line}");
    assert!(line.contains("XRUN 3 · GAPS 4"), "{line}");
}

#[test]
fn stream_status_distinguishes_callback_backend_and_saved_blocks() {
    let telemetry = EngineTelemetry::default();
    telemetry
        .health
        .last_buffer_frames
        .store(512, Ordering::Relaxed);
    let line = stream_status_metrics(&latency_stream_info(Some(256)), &telemetry, 128, false);
    assert!(line.contains("CALLBACK BLOCK 10.7 MS"), "{line}");
    telemetry
        .health
        .last_buffer_frames
        .store(0, Ordering::Relaxed);
    let line = stream_status_metrics(&latency_stream_info(Some(256)), &telemetry, 128, false);
    assert!(line.contains("BACKEND BUFFER 5.3 MS"), "{line}");
    let line = stream_status_metrics(&latency_stream_info(None), &telemetry, 128, false);
    assert!(line.contains("SET BUFFER 2.7 MS"), "{line}");
}

#[test]
fn stream_status_does_not_present_stale_prediction_as_live() {
    let telemetry = EngineTelemetry::default();
    telemetry
        .predicted_playback_delay_us
        .store(8100, Ordering::Relaxed);
    telemetry
        .health
        .last_buffer_frames
        .store(256, Ordering::Relaxed);
    let line = stream_status_metrics(&latency_stream_info(Some(256)), &telemetry, 128, true);
    assert!(line.contains("LAST PREDICTED OUTPUT 8.1 MS"), "{line}");
    telemetry
        .predicted_playback_delay_us
        .store(0, Ordering::Relaxed);
    let line = stream_status_metrics(&latency_stream_info(Some(256)), &telemetry, 128, true);
    assert!(line.contains("LAST CALLBACK BLOCK 5.3 MS"), "{line}");
}
