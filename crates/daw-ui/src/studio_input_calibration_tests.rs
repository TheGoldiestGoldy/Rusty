// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn known_delayed_loopback_is_measured_and_noise_or_a_slip_is_rejected() {
    let rate = 48_000;
    let probe = latency_probe(rate);
    let starts = [1000, 29_800, 58_600];
    let mut samples = (0..83_000)
        .map(|i| StereoFrame {
            left: (i as f32 * 0.075).sin() * 0.001,
            right: (i as f32 * 0.031).cos() * 0.001,
        })
        .collect::<Vec<_>>();
    assert!(measure_probe_delay(&samples, &probe, starts, rate).is_err());
    for start in starts {
        for (frame, value) in samples[(start + 317) as usize..].iter_mut().zip(&probe) {
            frame.right -= value * 0.42;
        }
    }
    assert_eq!(
        measure_probe_delay(&samples, &probe, starts, rate).unwrap(),
        317
    );
    samples[(starts[2] + 317) as usize..][..probe.len()].fill(StereoFrame::ZERO);
    for (frame, value) in samples[(starts[2] + 917) as usize..].iter_mut().zip(&probe) {
        frame.right = *value;
    }
    assert!(measure_probe_delay(&samples, &probe, starts, rate).is_err());
}

#[test]
fn pulse_44k1_offsets_follow_both_saved_buffer_and_fixed_request() {
    let source = CaptureSource {
        id: cpal::DeviceId::new(cpal::HostId::PulseAudio, "source"),
        label: "Pulse input".into(),
        channels: 2,
    };
    let channels = InputChannelMap::Stereo(0);
    let mut info = daw_engine::DriverInfo {
        backend: "PulseAudio".into(),
        device: "Pulse output".into(),
        device_id: "pulseaudio:sink".into(),
        sample_rate: 44_100,
        channels: 2,
        physical_output_channels: 2,
        requested_fixed_buffer_frames: Some(256),
        buffer_selection: daw_engine::driver::BufferSelection::Fixed,
        negotiated_buffer_frames: Some(256),
        jack_buffer_frames_at_open: None,
        jack_route: None,
        rt_scheduling: daw_engine::realtime::PriorityStatus::Unavailable,
        render_workers: 0,
    };
    let old_key =
        |rate, saved| input_route_key(&source.id, channels, &info.device_id, rate, saved, None);
    let dir = std::env::temp_dir().join(format!("rusty-pulse-offset-{}", std::process::id()));
    let mut studio = Studio::with_sample_rate(44_100);
    studio.settings.config_dir = Some(dir.clone());
    let measured = |frames| InputCalibration {
        measured: Some(frames),
        ..InputCalibration::default()
    };
    for saved in [32, 64, 128] {
        let old = old_key(44_100, saved);
        studio
            .write_input_calibration(old.clone(), measured(90))
            .unwrap();
        let offset = |settings: &AppSettings, observed| {
            input_offset_for_output(settings, &source, channels, &info, observed, saved)
        };
        assert_eq!(offset(&studio.settings, 256), None);
        let key = calibration_key_for_output(&source, channels, &info, 0, saved).unwrap();
        studio.write_input_calibration(key, measured(310)).unwrap();
        let reopened = AppSettings::load(Some(dir.clone()));
        assert_eq!(reopened.input_calibrations[&old].offset(), Some(90));
        assert_eq!(offset(&reopened, 512), Some(310));
    }
    let key = |info: &daw_engine::DriverInfo, saved| {
        calibration_key_for_output(&source, channels, info, 256, saved).unwrap()
    };
    assert_eq!(key(&info, 256), old_key(44_100, 256));
    info.requested_fixed_buffer_frames = None;
    assert_eq!(key(&info, 32), old_key(44_100, 32));
    info.sample_rate = 48_000;
    info.requested_fixed_buffer_frames = Some(256);
    assert_eq!(key(&info, 32), old_key(48_000, 32));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn negotiated_native_output_periods_and_pipewire_mode_do_not_share_calibrations() {
    use daw_engine::driver::BufferSelection;
    let source = CaptureSource {
        id: cpal::DeviceId::new(cpal::HostId::Alsa, "source"),
        label: "input".into(),
        channels: 2,
    };
    let channels = InputChannelMap::Stereo(0);
    let mut info = daw_engine::DriverInfo {
        backend: "Alsa".into(),
        device: "output".into(),
        device_id: "alsa:output".into(),
        sample_rate: 48_000,
        channels: 2,
        physical_output_channels: 2,
        requested_fixed_buffer_frames: Some(128),
        buffer_selection: BufferSelection::Fixed,
        negotiated_buffer_frames: Some(128),
        jack_buffer_frames_at_open: None,
        jack_route: None,
        rt_scheduling: daw_engine::realtime::PriorityStatus::Unavailable,
        render_workers: 0,
    };
    let key = |info: &daw_engine::DriverInfo, observed| {
        calibration_key_for_output(&source, channels, info, observed, 128)
    };
    let exact = key(&info, 128).unwrap();
    let legacy = input_route_key(&source.id, channels, &info.device_id, 48_000, 128, None);
    let dir = std::env::temp_dir().join(format!("rusty-calibration-period-{}", std::process::id()));
    let mut studio = Studio::with_sample_rate(48_000);
    studio.settings.config_dir = Some(dir.clone());
    let measured = |frames| InputCalibration {
        measured: Some(frames),
        ..InputCalibration::default()
    };
    studio
        .write_input_calibration(legacy.clone(), measured(99))
        .unwrap();
    assert_ne!(
        exact, legacy,
        "the generic legacy key does not prove an exact prior period"
    );
    assert_eq!(
        input_offset_for_output(&studio.settings, &source, channels, &info, 128, 128),
        None
    );
    studio
        .write_input_calibration(exact.clone(), measured(131))
        .unwrap();
    assert_eq!(
        input_offset_for_output(&studio.settings, &source, channels, &info, 128, 128),
        Some(131)
    );
    info.negotiated_buffer_frames = Some(256);
    let rounded = key(&info, 256).unwrap();
    assert_ne!(
        exact, rounded,
        "rounded ALSA period must require a distinct calibration"
    );
    assert_eq!(
        input_offset_for_output(&studio.settings, &source, channels, &info, 256, 128),
        None
    );
    studio
        .write_input_calibration(rounded.clone(), measured(262))
        .unwrap();
    assert_eq!(
        input_offset_for_output(&studio.settings, &source, channels, &info, 256, 128),
        Some(262)
    );
    let reopened = AppSettings::load(Some(dir.clone()));
    assert_eq!(reopened.input_calibrations[&legacy].offset(), Some(99));
    assert_eq!(reopened.input_calibrations[&exact].offset(), Some(131));
    assert_eq!(reopened.input_calibrations[&rounded].offset(), Some(262));
    assert!(reopened.confirmed_input_calibrations.is_empty());
    fs::remove_dir_all(dir).unwrap();
    // Callback block length is not necessarily the backend's negotiated period.
    assert_eq!(key(&info, 64).as_deref(), Some(rounded.as_str()));
    info.backend = "PipeWire".into();
    info.device_id = "pipewire:output".into();
    info.negotiated_buffer_frames = Some(128);
    let fixed = key(&info, 128).unwrap();
    info.requested_fixed_buffer_frames = None;
    info.buffer_selection = BufferSelection::ServerManaged;
    let auto = key(&info, 128).unwrap();
    assert_ne!(fixed, auto, "server-managed quantum is not the fixed route");
    assert_ne!(
        key(&info, 256).unwrap(),
        auto,
        "live quantum change invalidates old offset"
    );
    info.negotiated_buffer_frames = None;
    assert!(
        key(&info, 0).is_none(),
        "unknown quantum cannot identify calibration"
    );
}

#[test]
fn calibration_settings_explains_unmatched_route_and_keeps_history() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.backend = Backend::Alsa;
    studio.settings.alsa_output = None;
    studio.selected_track = None;
    let source = CaptureSource {
        id: cpal::DeviceId::new(cpal::HostId::Alsa, "source"),
        label: "test input".into(),
        channels: 2,
    };
    studio.capture_devices = Some((Instant::now(), Ok(vec![source.clone()])));
    let historical = input_route_key(
        &source.id,
        InputChannelMap::Stereo(0),
        "old-output",
        48_000,
        128,
        None,
    );
    studio.settings.input_calibrations.insert(
        historical.clone(),
        InputCalibration {
            measured: Some(111),
            ..InputCalibration::default()
        },
    );
    studio.warm_output_once();
    assert!(studio.current_audio_driver().is_some());
    let ctx = eg_test_context();
    let out = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.settings_input_calibration(ui));
        },
    );
    assert!(out.shapes.iter().any(|shape| matches!(&shape.shape, egui::epaint::Shape::Text(text) if text.galley.text().contains("no saved offset for this route and buffer"))));
    assert_eq!(
        studio.settings.input_calibrations[&historical].offset(),
        Some(111)
    );
}

#[test]
fn manual_and_measured_preferences_survive_restart_and_follow_the_route() {
    let dir = std::env::temp_dir().join(format!("rusty-calibration-prefs-{}", std::process::id()));
    let mut studio = Studio::with_sample_rate(48_000);
    studio.settings.config_dir = Some(dir.clone());
    let input = |name| cpal::DeviceId::new(cpal::HostId::PulseAudio, name);
    let key = |source, output, rate, period| {
        input_route_key(
            &input(source),
            InputChannelMap::Mono(0),
            output,
            rate,
            period,
            None,
        )
    };
    let first = key("source-a", "output-a", 48_000, 128);
    let second = key("source-b", "output-a", 48_000, 128);
    studio
        .write_input_calibration(
            first.clone(),
            InputCalibration {
                measured: Some(317),
                reported: Some(128),
                manual: Some(-23),
            },
        )
        .unwrap();
    studio
        .write_input_calibration(
            second.clone(),
            InputCalibration {
                manual: Some(23),
                ..InputCalibration::default()
            },
        )
        .unwrap();
    let reopened = AppSettings::load(Some(dir.clone()));
    assert_eq!(reopened.input_calibrations[&first].offset(), Some(-23));
    assert_eq!(reopened.input_calibrations[&first].measured, Some(317));
    assert_eq!(reopened.input_calibrations[&second].offset(), Some(23));
    assert!(reopened.confirmed_input_calibrations.is_empty());
    for other in [
        key("source-a", "output-b", 48_000, 128),
        key("source-a", "output-a", 44_100, 128),
        key("source-a", "output-a", 48_000, 256),
    ] {
        assert!(!reopened.input_calibrations.contains_key(&other));
    }
    let mut updated = reopened.input_calibrations[&first];
    updated.manual = None;
    studio
        .write_input_calibration(first.clone(), updated)
        .unwrap();
    assert_eq!(
        AppSettings::load(Some(dir.clone())).input_calibrations[&first].offset(),
        Some(317)
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn high_rate_preferences_keep_offsets_within_the_same_time_limit_after_reload() {
    let dir = std::env::temp_dir().join(format!(
        "rusty-calibration-high-rate-{}",
        std::process::id()
    ));
    let input = cpal::DeviceId::new(cpal::HostId::Jack, "input");
    let key = input_route_key(
        &input,
        InputChannelMap::Mono(1),
        "jack:output",
        192_000,
        256,
        Some("fixture"),
    );
    let mut studio = Studio::with_sample_rate(48_000);
    studio.settings.config_dir = Some(dir.clone());
    studio
        .write_input_calibration(
            key.clone(),
            InputCalibration {
                measured: Some(96_000),
                reported: Some(144_000),
                manual: Some(-95_000),
            },
        )
        .unwrap();
    let reopened = AppSettings::load(Some(dir.clone()));
    assert_eq!(reopened.input_calibrations[&key].offset(), Some(-95_000));
    assert_eq!(reopened.input_calibrations[&key].measured, Some(96_000));
    assert_eq!(reopened.input_calibrations[&key].reported, Some(144_000));
    let mut entry = reopened.input_calibrations[&key];
    entry.manual = Some(-96_001);
    studio.write_input_calibration(key.clone(), entry).unwrap();
    assert_eq!(
        AppSettings::load(Some(dir.clone())).input_calibrations[&key].offset(),
        Some(96_000)
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn corrected_hardware_take_reopens_on_the_exact_sample_and_clips_at_zero() {
    let dir = std::env::temp_dir().join(format!("rusty-calibrated-take-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for corrected_start in [173_i64, -31] {
        let rate = 48_000;
        let offset = 317;
        let origin = 1_000_000_000;
        let mut studio = Studio::with_sample_rate(rate);
        studio.project = Project::new("Calibrated hardware take", Tempo::default());
        studio.project.metronome_enabled = false;
        studio.project.tracks = vec![Track::new(1, "Take", TrackKind::Audio)];
        studio.next_id = 2;
        let mut graph = GraphBuilder::new(rate);
        graph.add_node(NodeSpec::master(MASTER_ID));
        let (mut control, mut engine) = daw_engine::create_engine(graph.build().unwrap());
        control.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved_at(&mut [0.0; 256], 2, origin);
        let calibration = CalibratedTake {
            clock: control.telemetry().live_clock().unwrap(),
            offset,
        };
        let elapsed = (corrected_start + offset) as u64 * 1_000_000_000 / u64::from(rate);
        let clock = Arc::new(CaptureClock {
            live_origin_ns: origin,
            first_capture: AtomicU64::new(elapsed),
            ..CaptureClock::default()
        });
        let path = dir.join(format!("take-{corrected_start}.wav"));
        let (mut producer, consumer) = rtrb::RingBuffer::new(256);
        for frame in 0..192 {
            let left = if frame == 72 { 0.5 } else { 0.0 };
            producer.push(StereoFrame { left, right: 0.0 }).unwrap();
        }
        let stop = Arc::new(AtomicBool::new(false));
        let preview = Arc::new(CapturePreview::new());
        let worker = spawn_wav_writer(
            partial_path(&path),
            consumer,
            Arc::clone(&stop),
            rate,
            2,
            Arc::clone(&preview),
        )
        .unwrap();
        studio.recorder = Some(ActiveRecording {
            input_stream: None,
            #[cfg(feature = "native-pipewire")]
            native: None,
            tap: None,
            timing: None,
            stop,
            worker: Some(worker),
            dropped: Arc::default(),
            path: path.clone(),
            track_id: 1,
            start_frame: 0,
            arm_frame: 0,
            armed_ns: 0,
            clock,
            calibration: Some(calibration),
            output_delay_frames: 128,
            preview,
            alignment: RecordingAlignment::default(),
            progress_frames: 0,
            progress_at: Instant::now(),
            passes: None,
        });
        studio.finish_recording();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let path_project = dir.join(format!("calibrated-{corrected_start}.rusty"));
        atomic_save_project(&path_project, &serde_json::to_vec(&studio.project).unwrap()).unwrap();
        studio.load_project_path(path_project);
        let clip = &studio.project.tracks[0].clips[0];
        let ClipKind::Audio(audio) = &clip.kind else {
            panic!("expected a WAV take")
        };
        assert_eq!(
            audio.source_offset_frames,
            corrected_start.min(0).unsigned_abs()
        );
        let graph = studio.compiled_graph_with_live(false).unwrap();
        let (mut control, mut engine) = daw_engine::create_engine(graph);
        control.immediate(EngineCommand::Play).unwrap();
        let mut out = [0.0_f32; 1024];
        engine.process_interleaved(&mut out, 2);
        assert_eq!(
            out.chunks_exact(2).position(|frame| frame[0].abs() > 0.1),
            Some((corrected_start + 72) as usize)
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
