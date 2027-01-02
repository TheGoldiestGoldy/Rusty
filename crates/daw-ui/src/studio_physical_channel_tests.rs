// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

const VIRTUAL_RATE: u32 = 48_000;

fn fixture_graph() -> daw_engine::AudioGraph {
    let mut builder = GraphBuilder::new(VIRTUAL_RATE);
    for (id, left, right) in [(1, 0.125, -0.25), (2, 0.375, -0.5)] {
        builder.add_node(NodeSpec::audio(
            id,
            Source::Samples {
                frames: vec![StereoFrame { left, right }; VIRTUAL_RATE as usize * 3].into(),
                start_frame: 0,
            },
        ));
    }
    builder.add_node(NodeSpec::master(MASTER_ID));
    builder.add_node(NodeSpec::returns(HARDWARE_OUTPUT_OFFSET + 1));
    builder.route(1, MASTER_ID, 1.0);
    builder.route(2, HARDWARE_OUTPUT_OFFSET + 1, 1.0);
    builder.add_hardware_output(1, HARDWARE_OUTPUT_OFFSET + 1);
    builder.build().unwrap()
}

fn fixture_capture(source: &CaptureSource, period: u32) -> Result<CaptureInput, String> {
    CaptureInput::open(
        source,
        InputChannelMap::Mono(4),
        VIRTUAL_RATE,
        period,
        RecordingMonitor::shared(),
    )
}

fn verify_mono_take(mut input: CaptureInput, expected: f32, backend: &str) {
    let root = PathBuf::from(std::env::var_os("RUSTY_095_ARTIFACTS").unwrap());
    let take = root.join(format!("{backend}-channel-5.wav"));
    if take.exists() {
        fs::remove_file(&take).unwrap();
    }
    input.wait_ready().unwrap();
    let parts = input
        .prepare_take(&take, VIRTUAL_RATE, InputChannelMap::Mono(4), None)
        .unwrap();
    let _ = arm_capture(&parts.clock);
    let deadline = Instant::now() + Duration::from_secs(3);
    while parts.clock.accepted_frames.load(Ordering::Acquire) < 2048 {
        assert!(
            Instant::now() < deadline,
            "The virtual input did not advance"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(parts.stream);
    parts.stopped.store(true, Ordering::Release);
    parts.writer.join().unwrap().unwrap();
    assert_eq!(parts.dropped.load(Ordering::Acquire), 0);
    finalize_take(&partial_path(&take), &take).unwrap();
    let mut reader = hound::WavReader::open(take).unwrap();
    assert_eq!(reader.spec().channels, 1);
    assert_eq!(reader.spec().sample_rate, VIRTUAL_RATE);
    let samples: Vec<_> = reader.samples::<f32>().map(Result::unwrap).collect();
    assert!(
        samples.len() >= 2048
            && samples
                .iter()
                .all(|sample| (sample - expected).abs() < 0.0001)
    );
}

fn wait_for_output(driver: &mut AudioDriver) {
    driver.controller().immediate(EngineCommand::Play).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while driver.telemetry().project_frame.load(Ordering::Acquire) < 4096 {
        assert!(
            Instant::now() < deadline,
            "The virtual output did not advance"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn h03_hardware_pairs_are_stereo_and_pair_zero_is_folded_once() {
    assert_eq!(hardware_pair_label(0), "out 1+2");
    assert_eq!(hardware_pair_label(2), "out 5+6");
    assert_eq!(
        first_listed_pair("to master"),
        0,
        "a track route is not pair 0"
    );
    assert_eq!(
        first_listed_pair("out 1+2"),
        1,
        "master's default already names pair 0"
    );
    assert_eq!(first_listed_pair("OUT 1+2"), 1);
}

#[test]
fn hardware_routes_are_session_only_and_offline_keeps_its_stereo_mix() {
    let mut studio = Studio::with_sample_rate(VIRTUAL_RATE);
    studio.add_audio_track();
    let id = studio.selected_track.unwrap();
    let jack = jack_capture_source(5);
    studio.apply_track_input(
        id,
        InputChoice::Source {
            id: jack.saved_id().into_owned(),
            label: jack.label,
            channels: InputChannelMap::Mono(4),
        },
    );
    let track = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == id)
        .unwrap();
    assert_eq!(studio.live_input_channels(track), InputChannelMap::Mono(4));
    assert_eq!(track.record_input_channels, RecordInputChannels::Stereo);
    studio.hardware_outputs.master = Some(1);
    studio.hardware_outputs.tracks.insert(id, 1);
    assert_eq!(
        studio.compiled_graph().unwrap().required_output_channels(),
        4
    );
    assert_eq!(
        studio
            .compiled_graph_with_plugins(PluginGraphMode::Offline, false)
            .unwrap()
            .required_output_channels(),
        1
    );
}

#[test]
#[ignore = "requires isolated five-channel ALSA fixed-width file PCMs"]
fn private_alsa_five_channels_preserve_channel_identity() {
    let path = std::env::var("ALSA_CONFIG_PATH").unwrap();
    assert!(path.contains("virtual-095"));
    let ambiguous = alsa_capture_source(
        daw_engine::driver::DeviceChoice {
            id: cpal::DeviceId::new(cpal::HostId::Alsa, "odd_095"),
            label: "convertible ALSA alias".into(),
        },
        daw_engine::alsa_reserve::reserve,
        |id| daw_engine::driver::alsa_input_channels(id, VIRTUAL_RATE),
    );
    assert_eq!(ambiguous.channels, 2);
    assert!(InputChannelMap::default().supported_by(ambiguous.channels));
    assert!(fixture_capture(&ambiguous, 1024).is_err());
    let output = cpal::DeviceId::new(cpal::HostId::Alsa, "observed_095");
    let config = DriverConfig {
        backend_preference: Backend::Alsa,
        device_id: Some(output.clone()),
        buffer_frames: 1024,
        promote_realtime: false,
        ..DriverConfig::default()
    };
    let mut driver = AudioDriver::start(fixture_graph(), &config).unwrap();
    assert_eq!(driver.info().physical_output_channels, 5);
    assert_eq!(driver.info().device_id, output.to_string());
    wait_for_output(&mut driver);
    drop(driver);
    let id = cpal::DeviceId::new(cpal::HostId::Alsa, "injected_095");
    let channels = daw_engine::driver::alsa_input_channels(&id, VIRTUAL_RATE).unwrap();
    assert_eq!(channels, 5);
    let capture = CaptureSource {
        id,
        label: "isolated ALSA capture".into(),
        channels,
    };
    verify_mono_take(fixture_capture(&capture, 1024).unwrap(), 0.625, "alsa");
    let stale = DriverConfig {
        device_id: Some(cpal::DeviceId::new(cpal::HostId::Alsa, "removed_095")),
        ..config
    };
    assert!(
        AudioDriver::start(fixture_graph(), &stale)
            .err()
            .unwrap()
            .to_string()
            .contains("removed_095")
    );
}

#[test]
#[ignore = "requires a private numbered JACK graph, a five-port witness, and the compiled Rusty control helper"]
fn private_jack_five_channels_and_reduced_width_are_strict() {
    let server = std::env::var("JACK_DEFAULT_SERVER").unwrap();
    assert!(server.starts_with("rusty095-"));
    let width: usize = std::env::var("RUSTY_095_JACK_WIDTH")
        .unwrap()
        .parse()
        .unwrap();
    let helper = std::env::var_os("RUSTY_095_APP").unwrap();
    daw_engine::driver::set_jack_control_executable(helper.into());
    let captures = Studio::discover_capture_devices(Backend::Jack, VIRTUAL_RATE).unwrap();
    let capture = &captures[0];
    assert_eq!(capture.channels, width);
    let config = DriverConfig {
        backend_preference: Backend::Jack,
        promote_realtime: false,
        ..DriverConfig::default()
    };
    if width == 2 {
        assert!(AudioDriver::start(fixture_graph(), &config).is_err());
        assert!(fixture_capture(capture, 512).is_err());
        return;
    }
    assert_eq!(width, 5);
    let mut driver = AudioDriver::start(fixture_graph(), &config).unwrap();
    assert_eq!(driver.info().physical_output_channels, 5);
    let input = fixture_capture(capture, 512).unwrap();
    let pid = std::process::id();
    let connect = std::env::var_os("RUSTY_095_JACK_CONNECT").unwrap();
    let link = |source: &str, sink: &str| {
        assert!(
            std::process::Command::new(&connect)
                .args(["connect", source, sink])
                .status()
                .unwrap()
                .success()
        );
    };
    for channel in 0..5 {
        link(
            &format!("rusty095_witness:signal_{channel}"),
            &format!("cpal_client_{pid}_in:in_{channel}"),
        );
        link(
            &format!("cpal_client_{pid}_out:out_{channel}"),
            &format!("rusty095_witness:observe_{channel}"),
        );
    }
    wait_for_output(&mut driver);
    verify_mono_take(input, 0.625, "jack");
}

#[test]
fn listing_inputs_opens_no_used_card() {
    let mut opened = false;
    alsa_capture_source(
        daw_engine::driver::DeviceChoice {
            id: cpal::DeviceId::new(cpal::HostId::Alsa, "hw:CARD=Xx9,DEV=0"),
            label: "a used card".into(),
        },
        |_| Err::<(), _>("used"),
        |_| {
            opened = true;
            Some(2)
        },
    );
    assert!(!opened, "the used card was opened to count its inputs");
}
