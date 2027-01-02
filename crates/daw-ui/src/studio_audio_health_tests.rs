// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn h02_unknown_jack_output_is_not_advertised_as_playing() {
    assert_eq!(playback_route_status("Jack", None), "transport running");
    assert_eq!(playback_route_status("Alsa", None), "playing through Alsa");
}

#[test]
fn alsa_conversion_preserves_the_named_card_and_pcm() {
    let id = |s: &str| cpal::DeviceId::new(cpal::HostId::Alsa, s);
    assert_eq!(
        matching_plughw(&id("hw:CARD=A6,DEV=1")),
        Some(id("plughw:CARD=A6,DEV=1"))
    );
    for name in [
        "hw:CARD=2,DEV=1",
        "default",
        "plughw:CARD=A6,DEV=0",
        "hw:2,0",
    ] {
        assert!(matching_plughw(&id(name)).is_none());
    }
}

#[test]
fn jack_default_connections_release_a_lost_route_when_stopped() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.backend = Backend::Jack;
    let id = cpal::DeviceId::new(cpal::HostId::Jack, "output");
    studio.audio_health.pinned_output = Some(id.clone());
    studio.audio_health.lost_device = Some(LostOutput {
        id: Some(id),
        label: "JACK Output".into(),
        backend: Backend::Jack,
        jack_route: None,
    });
    studio.output_warm_attempted = true;
    studio.playing = true;
    studio.use_jack_default_connections();
    assert!(studio.audio_health.lost_device.is_some());
    studio.playing = false;
    studio.use_jack_default_connections();
    assert!(studio.audio_health.lost_device.is_none());
    assert!(studio.driver_config().device_id.is_none());
    assert!(!studio.output_warm_attempted);
}

#[test]
fn dropped_commands_add_both_engine_queues() {
    let telemetry = daw_engine::EngineTelemetry::default();
    assert_eq!(dropped_commands(&telemetry), 0);
    telemetry.queue_overflows.store(3, Ordering::Relaxed);
    telemetry.pending_overflows.store(2, Ordering::Relaxed);
    assert_eq!(dropped_commands(&telemetry), 5);
}

#[test]
fn buffer_sizes_include_32_save_and_reload_and_show_latency() {
    let dir = std::env::temp_dir().join(format!("rustie-buffer-{}", std::process::id()));
    let path = dir.join("frames");
    assert_eq!(load_buffer_frames(&path), 128, "default");
    save_buffer_frames(&path, 32).unwrap();
    assert_eq!(load_buffer_frames(&path), 32);
    fs::write(&path, "77\n").unwrap();
    assert_eq!(load_buffer_frames(&path), 128, "invalid sizes fall back");
    assert!((buffer_latency_ms(256, 48_000) - 5.333).abs() < 0.01);
    fs::remove_dir_all(dir).unwrap();
}

fn buffer_fixture_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("rusty-buffer-{tag}-{}", std::process::id()));
    fs::create_dir_all(&path).unwrap();
    path
}

fn parked_buffer_studio() -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.backend = Backend::Alsa;
    studio.settings.alsa_output = None;
    studio.warm_output_once();
    assert!(
        studio.parked_driver.is_some(),
        "private ALSA output did not open"
    );
    studio
}

/// Stop during a performance, on an output that has just died: no callback will
/// confirm the end of the take. It must end anyway and free undo.
#[test]
fn a_dead_output_after_stop_ends_the_performance() {
    let mut studio = parked_buffer_studio();
    let (control, _renderer) = daw_engine::create_engine(studio.compiled_graph().unwrap());
    studio.session_performance = Some(SessionPerformanceCapture {
        ticket: 1,
        telemetry: Arc::clone(control.telemetry()),
        graph_swaps: 0,
        awaiting_fresh_graph: false,
        interrupted_end: None,
        tracks: Vec::new(),
        mix: None,
        ending: true,
        return_to_arrangement: false,
        failure: None,
    });
    studio.history_step(false);
    let error = studio.error.take().unwrap();
    assert!(error.contains("finish recording"), "{error}");
    let ctx = egui::Context::default();
    studio.poll_audio_health(&ctx);
    assert!(studio.session_performance.is_some(), "a live output waits");
    // The private output runs, so its last callback is made to look old. A
    // callback can arrive in between; then it is made old again.
    for _ in 0..200 {
        let Some(parked) = &studio.parked_driver else {
            break;
        };
        let telemetry = Arc::clone(parked.driver.telemetry());
        let count = telemetry.callbacks.load(Ordering::Relaxed);
        let old = Instant::now() - Duration::from_secs(3);
        studio.audio_health.callback_watch = Some((Arc::as_ptr(&telemetry) as usize, count, old));
        studio.poll_audio_health(&ctx);
    }
    assert!(studio.session_performance.is_none());
    assert!(studio.parked_driver.is_none());
    studio.error = None;
    studio.history_step(false);
    assert_eq!(studio.error, None);
}

#[test]
fn buffer_preference_save_failure_keeps_the_open_stream_and_old_clock() {
    let dir = buffer_fixture_dir("save-failure");
    let mut studio = parked_buffer_studio();
    let before = Arc::clone(studio.current_audio_driver().unwrap().telemetry());
    let generation = studio.audio_reconfig_generation;
    studio.settings.calibration_status = Some("loopback measured".into());
    // A directory cannot be replaced by a preference file.
    studio.set_buffer_frames_at(256, &dir);
    assert_eq!(studio.buffer_frames, 128);
    assert_eq!(studio.audio_reconfig_generation, generation);
    assert!(Arc::ptr_eq(
        &before,
        studio.current_audio_driver().unwrap().telemetry()
    ));
    assert_eq!(
        studio.settings.calibration_status.as_deref(),
        Some("loopback measured")
    );
    assert!(
        studio
            .error
            .as_deref()
            .is_some_and(|e| e.contains("could not save"))
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn stopped_buffer_change_rewarms_output_and_invalidates_old_measurement_banner() {
    let dir = buffer_fixture_dir("reopen");
    let path = dir.join("frames");
    let mut studio = parked_buffer_studio();
    let before = Arc::clone(studio.current_audio_driver().unwrap().telemetry());
    studio.settings.calibration_status = Some("loopback measured".into());
    studio.set_buffer_frames_at(256, &path);
    assert_eq!(studio.buffer_frames, 256);
    assert_eq!(load_buffer_frames(&path), 256);
    studio.warm_output_once();
    let driver = studio
        .current_audio_driver()
        .expect("new stopped output should be reopened");
    assert!(!Arc::ptr_eq(&before, driver.telemetry()));
    assert_eq!(studio.parked_driver.as_ref().unwrap().buffer_frames, 256);
    assert_ne!(
        studio.settings.calibration_status.as_deref(),
        Some("loopback measured")
    );
    assert!(!studio.playing);
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(feature = "native-pipewire")]
#[test]
fn pipewire_buffer_paint_does_not_apply_until_an_explicit_same_size_choice() {
    let dir = buffer_fixture_dir("pipewire-picker");
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.backend = Backend::PipeWire;
    studio.pipewire.fixed_quantum = false;
    studio.settings.config_dir = Some(dir.clone());
    let draw = |studio: &mut Studio, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.audio_output_controls(ui));
            },
        )
    };
    let text_pos = |out: &egui::FullOutput, label: &str| {
        out.shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + text.galley.rect.center().to_vec2())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing buffer control {label}"))
    };
    let click = |studio: &mut Studio, pos| {
        let event = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = draw(studio, vec![egui::Event::PointerMoved(pos)]);
        let _ = draw(studio, vec![event(true)]);
        draw(studio, vec![event(false)])
    };
    let generation = studio.audio_reconfig_generation;
    let _ = draw(&mut studio, vec![]);
    let out = draw(&mut studio, vec![]);
    assert!(
        !studio.pipewire.fixed_quantum,
        "painting must not change server-managed mode"
    );
    assert_eq!(studio.audio_reconfig_generation, generation);
    let combo = text_pos(&out, "server managed");
    let _ = click(&mut studio, combo);
    let popup = draw(&mut studio, vec![]);
    assert!(
        !studio.pipewire.fixed_quantum,
        "opening the list must not apply"
    );
    let row = text_pos(&popup, "128 frames · 2.7 ms");
    let _ = click(&mut studio, row);
    assert!(
        studio.pipewire.fixed_quantum,
        "choosing the same size explicitly enables fixed mode"
    );
    assert_eq!(studio.audio_reconfig_generation, generation + 1);
    let _ = draw(&mut studio, vec![]);
    assert_eq!(studio.audio_reconfig_generation, generation + 1);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_device_that_comes_back_clears_the_lost_message() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.backend = Backend::Alsa;
    let id = cpal::DeviceId::new(cpal::HostId::Alsa, "hw:CARD=A6,DEV=0");
    studio.audio_health.lost_device = Some(LostOutput {
        id: Some(id.clone()),
        label: "AIR 192|6".into(),
        backend: Backend::Alsa,
        jack_route: None,
    });
    studio.audio_health.pinned_output = Some(id.clone());
    studio.error = Some("disconnected".into());
    let replacement = cpal::DeviceId::new(cpal::HostId::Alsa, "hw:CARD=Other,DEV=0");
    studio.apply_device_probe(DeviceProbe {
        returned_output: Some(replacement),
        server_rate: Some(44_100),
        ..DeviceProbe::default()
    });
    assert!(studio.audio_health.lost_device.is_some());
    assert_eq!(studio.audio_health.server_rate, Some(44_100));
    studio.apply_device_probe(DeviceProbe {
        returned_output: Some(id.clone()),
        ..DeviceProbe::default()
    });
    assert!(studio.audio_health.lost_device.is_none());
    assert!(studio.status.contains("is back"));
    assert_eq!(studio.driver_config().device_id, Some(id));
}

#[test]
fn switching_back_to_a_previous_rate_reuses_its_decoded_media() {
    let mut studio = Studio::with_sample_rate(48_000);
    let path = PathBuf::from("/take.wav");
    let prepared = |rate: u32| PreparedAudio {
        asset: Arc::new(AudioAsset::Resident(Arc::new(
            daw_engine::media::ResidentAsset {
                id: daw_engine::media::AssetId {
                    content_digest: [0; 32],
                    sample_rate: std::num::NonZeroU32::new(rate).unwrap(),
                },
                frames: vec![StereoFrame::default(); (rate / 1000) as usize].into(),
            },
        ))),
        peaks: Arc::from([]),
        peak_windows: RefCell::default(),
        resident_pcm: RefCell::default(),
    };
    studio.media.insert(path.clone(), prepared(48_000));
    studio.switch_sample_rate(44_100);
    assert!(studio.media.is_empty(), "44.1 kHz media is decoded fresh");
    studio.media.insert(path.clone(), prepared(44_100));
    studio.switch_sample_rate(48_000);
    assert_eq!(
        studio.media[&path].frames(),
        48,
        "48 kHz media came back without decoding"
    );
    studio.switch_sample_rate(44_100);
    assert_eq!(studio.media[&path].frames(), 44);
}

#[test]
fn the_driver_config_carries_the_chosen_buffer() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.buffer_frames = 64;
    assert_eq!(studio.driver_config().buffer_frames, 64);
    studio.audio_health.server_rate = Some(44_100);
    assert_eq!(studio.play_sample_rate(), 44_100, "no pactl call on Play");
}

fn choice(id: &str, label: &str) -> daw_engine::driver::DeviceChoice {
    daw_engine::driver::DeviceChoice {
        id: cpal::DeviceId::new(cpal::HostId::Alsa, id),
        label: label.into(),
    }
}

/// The real identities on the AIR machine, with their repeated display names.
fn fixture_outputs() -> Vec<daw_engine::driver::DeviceChoice> {
    vec![
        choice(
            "default",
            "Default ALSA Output (currently PulseAudio Sound Server)",
        ),
        choice("sysdefault", "Default Audio Device"),
        choice(
            "sysdefault:CARD=A6",
            "AIR 192 6, USB Audio\nDefault Audio Device",
        ),
        choice(
            "front:CARD=A6,DEV=0",
            "AIR 192 6, USB Audio\nFront output / input",
        ),
        choice(
            "hw:CARD=A6,DEV=0",
            "AIR 192 6, USB Audio\nDirect hardware device without any conversions",
        ),
        choice(
            "plughw:CARD=A6,DEV=0",
            "AIR 192 6, USB Audio\nHardware device with all software conversions",
        ),
        choice(
            "iec958:CARD=A6,DEV=0",
            "AIR 192 6, USB Audio\nIEC958 (S/PDIF) Digital Audio Output",
        ),
        choice("usbstream:CARD=A6", "AIR 192 6\nUSB Stream Output"),
        choice(
            "front:CARD=PCH,DEV=0",
            "HDA Intel PCH, ALC887-VD Analog\nFront output / input",
        ),
        choice(
            "hw:CARD=PCH,DEV=0",
            "HDA Intel PCH, ALC887-VD Analog\nDirect hardware device without any conversions",
        ),
        choice(
            "hw:CARD=PCH,DEV=1",
            "HDA Intel PCH, ALC887-VD Digital\nDirect hardware device without any conversions",
        ),
        choice(
            "hdmi:CARD=PCH,DEV=3",
            "HDA Intel PCH, HDMI 0\nHDMI Audio Output",
        ),
        choice(
            "surround51:CARD=NVidia,DEV=3",
            "HDA NVidia, HDMI 0\nHDMI Audio Output",
        ),
    ]
}

#[test]
fn h03_short_output_list_leads_with_auto_air_and_builtin_and_keeps_every_id() {
    let outputs = fixture_outputs();
    let menu = build_output_menu(&outputs, None, None, None);
    assert_eq!(
        menu.auto_label,
        "auto · Default ALSA Output (currently PulseAudio Sound Server)"
    );
    assert_eq!(
        menu.primary
            .iter()
            .map(|entry| entry.label.as_str())
            .collect::<Vec<_>>(),
        ["AIR 192|6 · USB Audio", "built-in audio · ALC887-VD Analog"]
    );
    assert_eq!(menu.primary[0].id.id(), "hw:CARD=A6,DEV=0");
    assert_eq!(menu.primary[1].id.id(), "hw:CARD=PCH,DEV=0");
    let listed = menu.identities();
    for output in &outputs {
        let count = listed.iter().filter(|id| **id == &output.id).count();
        if output.id.id() == "default" {
            assert_eq!(count, 0, "auto is the default pcm's selector");
        } else {
            assert_eq!(count, 1, "{} stays reachable exactly once", output.id.id());
        }
    }
}

#[test]
fn h03_duplicate_display_names_stay_distinct_by_exact_id() {
    let outputs = vec![
        choice("front:CARD=A6,DEV=0", "AIR 192 6, USB Audio"),
        choice("hw:CARD=A6,DEV=0", "AIR 192 6, USB Audio"),
    ];
    let menu = build_output_menu(&outputs, None, None, None);
    assert_eq!(menu.primary[0].id.id(), "hw:CARD=A6,DEV=0");
    assert_eq!(menu.all.len(), 1);
    assert_eq!(
        menu.all[0].shown(true),
        "AIR 192 6, USB Audio · front:CARD=A6,DEV=0"
    );
}

#[test]
fn h03_an_absent_pin_stays_identifiable_and_is_not_rewritten() {
    let outputs = fixture_outputs();
    let pin = cpal::DeviceId::new(cpal::HostId::Alsa, "hw:CARD=A6,DEV=0");
    let menu = build_output_menu(&outputs, Some(&pin), Some("AIR 192|6"), None);
    assert_eq!(menu.entry(&pin).unwrap().id, pin);
    assert!(!menu.entry(&pin).unwrap().unavailable);
    let gone: Vec<_> = outputs
        .into_iter()
        .filter(|output| output.id != pin)
        .collect();
    let menu = build_output_menu(&gone, Some(&pin), Some("AIR 192|6"), None);
    let entry = menu.pinned.as_ref().unwrap();
    assert_eq!(entry.id, pin);
    assert!(entry.unavailable);
    assert_eq!(
        entry.shown(true),
        "saved output · AIR 192|6 · hw:CARD=A6,DEV=0 (unavailable)"
    );
    assert!(menu.auto_label.starts_with("auto · "));
}

#[test]
fn h03_a_saved_virtual_pcm_is_promoted_once_with_its_exact_id() {
    let outputs = fixture_outputs();
    let pin = cpal::DeviceId::new(cpal::HostId::Alsa, "usbstream:CARD=A6");
    let menu = build_output_menu(&outputs, Some(&pin), None, None);
    assert_eq!(menu.pinned.as_ref().unwrap().id, pin);
    assert!(!menu.pinned.as_ref().unwrap().unavailable);
    assert_eq!(
        menu.identities().iter().filter(|id| **id == &pin).count(),
        1
    );
}

#[test]
fn h03_no_headphone_endpoint_is_invented() {
    let menu = build_output_menu(&fixture_outputs(), None, None, None);
    assert!(
        !menu
            .identities()
            .iter()
            .any(|id| id.id().to_lowercase().contains("headphone"))
    );
    // An independently addressable headphone PCM is kept, but never promoted
    // over the main analog output.
    let mut outputs = fixture_outputs();
    outputs.push(choice(
        "hw:CARD=A6,DEV=1",
        "AIR 192 6, USB Audio\nHeadphones",
    ));
    let menu = build_output_menu(&outputs, None, None, None);
    assert_eq!(menu.primary[0].id.id(), "hw:CARD=A6,DEV=0");
    assert!(
        menu.all
            .iter()
            .any(|entry| entry.id.id() == "hw:CARD=A6,DEV=1")
    );
}

#[test]
fn h03_a_headphone_only_card_is_not_promoted_to_the_short_list() {
    let outputs = vec![
        choice("hw:CARD=A6,DEV=1", "AIR 192 6, USB Audio\nHeadphones"),
        choice("front:CARD=A6,DEV=1", "AIR 192 6, USB Audio\nHeadphones"),
    ];
    let menu = build_output_menu(&outputs, None, None, None);
    assert!(
        menu.primary.is_empty(),
        "nothing proves a headphone-only card is the main output"
    );
    assert_eq!(
        menu.all.len(),
        2,
        "both headphone identities stay reachable"
    );
}

#[test]
fn only_pulseaudio_itself_counts_as_holding_the_cards() {
    assert!(is_real_pulseaudio(
        "Server Name: pulseaudio\nServer Version: 17.0\n"
    ));
    assert!(!is_real_pulseaudio(
        "Server Name: PulseAudio (on PipeWire 1.6.12)\n"
    ));
    assert!(!is_real_pulseaudio(""));
}

#[test]
fn h03_the_default_sink_description_is_read_from_pactl() {
    let info = "Server Name: PulseAudio\nDefault Sink: alsa_output.usb-M-Audio_AIR_192_6-00.analog-stereo\nDefault Source: alsa_input.x\n";
    let sinks = "Sink #0\n\tState: RUNNING\n\tName: alsa_output.usb-M-Audio_AIR_192_6-00.analog-stereo\n\tDescription: AIR 192 6 Analog Stereo\n\tDriver: module-alsa-card.c\nSink #1\n\tName: alsa_output.pci-0000_00_1f.3.iec958-stereo\n\tDescription: Built-in Audio Digital Stereo (IEC958)\n";
    assert_eq!(
        default_sink_description(info, sinks).as_deref(),
        Some("AIR 192 6 Analog Stereo")
    );
    // Only the sink the server names as default can supply the label.
    assert_eq!(
        default_sink_description("Default Sink: sink.gone\n", sinks),
        None
    );
    assert_eq!(default_sink_description("", sinks), None);
    assert_eq!(
        default_sink_description(info, "Sink #1\n\tName: other\n\tDescription: Wrong\n"),
        None
    );
}

#[test]
fn h03_auto_names_the_sound_server_sink_only_when_alsa_default_is_pulseaudio() {
    let outputs = fixture_outputs();
    let menu = build_output_menu(&outputs, None, None, Some("AIR 192 6 Analog Stereo"));
    assert_eq!(menu.auto_label, "auto · AIR 192 6 Analog Stereo");
    assert!(
        menu.auto_help.contains("PulseAudio") && menu.auto_help.contains("AIR 192 6 Analog Stereo")
    );
    assert_eq!(
        build_output_menu(&outputs, None, None, None).auto_label,
        "auto · Default ALSA Output (currently PulseAudio Sound Server)"
    );
    // A direct ALSA default is never reinterpreted through the sound server.
    let mut direct = outputs.clone();
    direct[0] = choice("default", "Default Audio Device");
    assert_eq!(
        build_output_menu(&direct, None, None, Some("AIR 192 6 Analog Stereo")).auto_label,
        "auto · Default Audio Device"
    );
}

#[test]
fn h03_device_order_does_not_change_the_short_list() {
    let outputs = fixture_outputs();
    let mut reversed = outputs.clone();
    reversed.reverse();
    let forward = build_output_menu(&outputs, None, None, None);
    let backward = build_output_menu(&reversed, None, None, None);
    let labels = |menu: &OutputMenu| {
        menu.primary
            .iter()
            .map(|entry| entry.label.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(labels(&forward), labels(&backward));
    let identities = |menu: &OutputMenu| {
        let mut ids: Vec<String> = menu
            .identities()
            .iter()
            .map(|id| id.id().to_owned())
            .collect();
        ids.sort();
        ids
    };
    assert_eq!(identities(&forward), identities(&backward));
}

#[test]
fn h03_channel_names_distinguish_device_from_channels() {
    assert_eq!(output_channel_layout(0), "no channels");
    assert_eq!(output_channel_layout(1), "mono · channel 1");
    assert_eq!(output_channel_layout(2), "stereo · channels 1+2");
    assert_eq!(output_channel_layout(6), "6 channels · 1–6");
}

fn buffer_info(
    selection: daw_engine::driver::BufferSelection,
    requested: Option<u32>,
    negotiated: Option<u32>,
) -> daw_engine::DriverInfo {
    daw_engine::DriverInfo {
        backend: "Alsa".into(),
        device: "Default Audio Device".into(),
        device_id: "alsa:default".into(),
        sample_rate: 48_000,
        channels: 2,
        physical_output_channels: 2,
        requested_fixed_buffer_frames: requested,
        buffer_selection: selection,
        negotiated_buffer_frames: negotiated,
        jack_buffer_frames_at_open: None,
        jack_route: None,
        rt_scheduling: daw_engine::realtime::PriorityStatus::Unavailable,
        render_workers: 0,
    }
}

#[test]
fn ux18_buffer_report_separates_asked_backend_and_callback() {
    use daw_engine::driver::BufferSelection;
    let fixed =
        |requested, negotiated| buffer_info(BufferSelection::Fixed, Some(requested), negotiated);
    // Exact agreement collapses to one number, with the measurement kept.
    assert_eq!(
        buffer_report(&fixed(128, Some(128)), Some(128), Some((128, 128)), false),
        "128 frames · callback 128"
    );
    // The saved 32 was raised before the backend saw it; all three show.
    assert_eq!(
        buffer_report(&fixed(256, Some(256)), Some(32), Some((256, 256)), false),
        "set 32, asked 256 · backend 256 · callback 256"
    );
    // A backend that reports no period must not borrow the request.
    assert_eq!(
        buffer_report(&fixed(128, None), Some(128), Some((21, 272)), false),
        "asked 128 · backend period unknown · callback 21-272"
    );
    // JACK and a Pulse default: the server owns the period.
    assert_eq!(
        buffer_report(
            &buffer_info(BufferSelection::ServerManaged, None, Some(1024)),
            Some(128),
            Some((1024, 1024)),
            false
        ),
        "server-managed, backend 1024 · callback 1024"
    );
    // A saved size the backend cannot offer is not "server-managed".
    assert_eq!(
        buffer_report(
            &buffer_info(
                BufferSelection::Unsupported {
                    requested: 32,
                    min: 64,
                    max: 1024
                },
                None,
                None
            ),
            Some(32),
            None,
            false
        ),
        "set 32 not offered (64-1024), using the backend default · callback pending"
    );
    // Pulse transforms the request before selection: the saved value must
    // survive even when the transformed request is the one refused, and
    // the backend's own default period is named so the callback size
    // cannot be mistaken for it.
    assert_eq!(
        buffer_report(
            &buffer_info(
                BufferSelection::Unsupported {
                    requested: 256,
                    min: 512,
                    max: 4096
                },
                None,
                Some(1024)
            ),
            Some(32),
            Some((1024, 1024)),
            false
        ),
        "set 32, asked 256: neither offered (512-4096), backend default 1024 · callback 1024"
    );
    // A historical range is labelled when the stream has stopped.
    assert_eq!(
        buffer_report(&fixed(256, Some(256)), Some(32), Some((512, 512)), true),
        "set 32, asked 256 · backend 256 · callback 512 (stalled)"
    );
}

#[test]
fn ux18_a_parked_fallback_is_never_adopted_as_the_requested_route() {
    assert!(parked_route_matches(
        Backend::PulseAudio,
        "PulseAudio",
        None
    ));
    assert!(parked_route_matches(Backend::Jack, "Jack", None));
    // Requested PulseAudio fell back to ALSA: the cause is kept and the
    // route is retried rather than reused.
    assert!(!parked_route_matches(
        Backend::PulseAudio,
        "Alsa",
        Some("PulseAudio: no server")
    ));
    // The actual backend alone is not enough without the cause.
    assert!(!parked_route_matches(Backend::PulseAudio, "Alsa", None));
    // A cause on the requested backend name is still a fallback.
    assert!(!parked_route_matches(
        Backend::Alsa,
        "Alsa",
        Some("Alsa: busy")
    ));
}

#[test]
fn ux18_callback_progress_distinguishes_pending_progressing_and_stalled() {
    let now = Instant::now();
    let timeout = Duration::from_secs(2);
    let (stalled, state) = callback_progress(None, 1, now, timeout);
    assert!(!stalled, "the first reading is pending, not stalled");
    let (stalled, state) =
        callback_progress(Some(state), 1, now + Duration::from_millis(500), timeout);
    assert!(!stalled);
    let (stalled, state) =
        callback_progress(Some(state), 2, now + Duration::from_millis(600), timeout);
    assert!(!stalled, "a new callback clears the watch");
    let (stalled, _) = callback_progress(Some(state), 2, now + Duration::from_secs(3), timeout);
    assert!(
        stalled,
        "no callback for longer than the timeout is a stall"
    );
}

#[test]
fn h03_the_saved_route_is_shown_apart_from_the_opened_one() {
    let pin = cpal::DeviceId::new(cpal::HostId::Alsa, "hw:CARD=A6,DEV=0");
    assert!(
        !saved_output_differs(None, Some("alsa:hw:CARD=A6,DEV=0")),
        "auto has no saved route"
    );
    assert!(!saved_output_differs(
        Some(&pin),
        Some("alsa:hw:CARD=A6,DEV=0")
    ));
    assert!(saved_output_differs(Some(&pin), Some("alsa:default")));
    assert!(
        saved_output_differs(Some(&pin), None),
        "no stream still names the saved choice"
    );
}

/// One frame of the ALSA route controls with the given pointer keys.
fn route_frame(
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
            egui::CentralPanel::default().show(ctx, |ui| studio.audio_route_controls(ui));
        },
    )
}

/// Painted text and where its centre sits, so a test can click it.
fn painted_text(output: &egui::FullOutput) -> Vec<(String, Pos2)> {
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some((
                text.galley.text().to_owned(),
                text.pos + text.galley.rect.center().to_vec2(),
            )),
            _ => None,
        })
        .collect()
}

fn pointer(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn open_output_menu(ctx: &egui::Context, studio: &mut Studio) -> egui::FullOutput {
    let first = route_frame(ctx, studio, vec![]);
    let combo = painted_text(&first)
        .into_iter()
        .find(|(text, _)| text.starts_with("auto · "))
        .expect("the closed combo shows auto with its resolved pcm")
        .1;
    route_frame(ctx, studio, vec![egui::Event::PointerMoved(combo)]);
    route_frame(ctx, studio, vec![pointer(combo, true)]);
    route_frame(ctx, studio, vec![pointer(combo, false)]);
    // The popup's contents are painted from the next frame on.
    route_frame(ctx, studio, vec![])
}

#[test]
fn h03_the_grouped_output_menu_opens_and_selects_the_air_route() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.backend = Backend::Alsa;
    studio.audio_health.outputs = fixture_outputs();
    let opened = open_output_menu(&ctx, &mut studio);
    let shown = painted_text(&opened);
    for expected in ["AIR 192|6 · USB Audio", "built-in audio · ALC887-VD Analog"] {
        assert!(
            shown.iter().any(|(text, _)| text == expected),
            "{expected} missing from {shown:?}"
        );
    }
    assert!(
        shown
            .iter()
            .any(|(text, _)| text.starts_with("all outputs · "))
    );
    // Only a free card can be opened. That stands before the first card, and
    // after the system default, which needs none.
    let height = |label: &str| {
        let row = shown.iter().find(|(text, _)| text == label);
        row.unwrap_or_else(|| panic!("{label} missing from {shown:?}"))
            .1
            .y
    };
    let note = height("alsa: only for a sound card that no other program uses.");
    assert!(note < height("AIR 192|6 · USB Audio"));
    let auto = shown.iter().rfind(|(text, _)| text.starts_with("auto · "));
    assert!(auto.unwrap().1.y < note);
    // Exact ids disambiguate the repeated display names under all outputs.
    assert!(
        shown
            .iter()
            .any(|(text, _)| text.contains("front:CARD=A6,DEV=0"))
    );
    let air = shown
        .iter()
        .find(|(text, _)| text == "AIR 192|6 · USB Audio")
        .unwrap()
        .1;
    route_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(air)]);
    route_frame(&ctx, &mut studio, vec![pointer(air, true)]);
    route_frame(&ctx, &mut studio, vec![pointer(air, false)]);
    assert_eq!(
        studio.settings.alsa_output.as_ref().map(cpal::DeviceId::id),
        Some("hw:CARD=A6,DEV=0")
    );
}

#[test]
fn h03_jack_identities_are_not_read_as_alsa_cards() {
    let jack = cpal::DeviceId::new(cpal::HostId::Jack, "output");
    assert_eq!(alsa_card(&jack), None);
    assert_eq!(
        alsa_card(&cpal::DeviceId::new(cpal::HostId::Alsa, "default")),
        None
    );
    assert_eq!(
        alsa_card(&cpal::DeviceId::new(cpal::HostId::Alsa, "hw:CARD=A6,DEV=0")),
        Some("A6")
    );
}

#[test]
fn a_used_card_is_greyed_and_says_who_uses_it() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.backend = Backend::Alsa;
    studio.audio_health.outputs = fixture_outputs();
    studio.audio_health.used_cards =
        [("A6".to_owned(), "AIR 192 6 · used by pulseaudio".to_owned())].into();
    let opened = open_output_menu(&ctx, &mut studio);
    let shown = painted_text(&opened);
    let row = shown
        .iter()
        .find(|(text, _)| text == "AIR 192 6 · used by pulseaudio")
        .unwrap_or_else(|| panic!("no such row in {shown:?}"))
        .1;
    route_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(row)]);
    route_frame(&ctx, &mut studio, vec![pointer(row, true)]);
    route_frame(&ctx, &mut studio, vec![pointer(row, false)]);
    assert_eq!(studio.settings.alsa_output, None);
}
