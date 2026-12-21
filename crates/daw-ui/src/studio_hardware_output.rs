// SPDX-License-Identifier: GPL-3.0-or-later

const HARDWARE_OUTPUT_OFFSET: u32 = 910_000;

#[cfg(test)]
thread_local! {
    static TEST_HARDWARE_OUTPUT_DEVICE: std::cell::RefCell<Option<(cpal::DeviceId, usize)>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn set_test_hardware_output_device(device: Option<(cpal::DeviceId, usize)>) {
    TEST_HARDWARE_OUTPUT_DEVICE.with(|slot| *slot.borrow_mut() = device);
}

/// Live monitor destinations, bound to the selected device for this project
/// session. The versioned project and the offline graph keep their stereo mix.
#[derive(Default)]
struct HardwareOutputRouting {
    device: Option<cpal::DeviceId>,
    master: Option<usize>,
    tracks: HashMap<u64, usize>,
}

impl HardwareOutputRouting {
    fn compile(
        &self,
        builder: &mut GraphBuilder,
        tracks: &HashMap<u64, Vec<u32>>,
        returns: &[(u64, u32)],
    ) -> HashMap<u32, u32> {
        builder.set_master_output_pair(self.master.unwrap_or(0));
        let mut endpoints = HashMap::new();
        let mut used_pairs = BTreeSet::new();
        for (&track, &pair) in &self.tracks {
            let destination = HARDWARE_OUTPUT_OFFSET + pair as u32;
            if let Some(nodes) = tracks.get(&track) {
                for &node in nodes {
                    endpoints.insert(node, destination);
                    used_pairs.insert(pair);
                }
            } else if let Some(&(_, node)) = returns.iter().find(|&&(id, _)| id == track) {
                endpoints.insert(node, destination);
                used_pairs.insert(pair);
            }
        }
        for pair in used_pairs {
            let destination = HARDWARE_OUTPUT_OFFSET + pair as u32;
            builder.add_node(NodeSpec::returns(destination));
            builder.add_hardware_output(pair, destination);
        }
        endpoints
    }
}

/// One stereo playback pair. The output path renders stereo pairs only;
/// individual mono output channels are not offered.
fn hardware_pair_label(pair: usize) -> String {
    format!("out {}+{}", pair * 2 + 1, pair * 2 + 2)
}

/// The first pair the picker lists. Pair 0 is folded into the default entry
/// when the default already names that same stereo pair (the master output).
fn first_listed_pair(default: &str) -> usize {
    usize::from(default.eq_ignore_ascii_case(&hardware_pair_label(0)))
}

fn hardware_output_picker(
    ui: &mut egui::Ui,
    key: impl std::hash::Hash,
    pair: Option<usize>,
    pairs: usize,
    default: &str,
    enabled: bool,
) -> Option<Option<usize>> {
    if pairs == 0 && pair.is_none() {
        return None;
    }
    let mut picked = None;
    let label = pair.map_or_else(|| default.to_owned(), |pair| {
        if pair < pairs { hardware_pair_label(pair) } else { "out unavailable".into() }
    });
    ui.add_enabled_ui(enabled, |ui| {
        egui::ComboBox::from_id_salt(key).width(92.0).selected_text(label).show_ui(ui, |ui| { eg_menu_body(ui);
            if ui.selectable_label(pair.is_none(), default)
                .on_hover_text(if pairs == 1 { "one stereo pair: channels 1+2." } else { "the channel's normal route." })
                .clicked() {
                picked = Some(None);
                ui.close();
            }
            for choice in first_listed_pair(default)..pairs {
                if ui.selectable_label(pair == Some(choice), hardware_pair_label(choice))
                    .on_hover_text(format!("stereo pair: channels {}+{}.", choice * 2 + 1, choice * 2 + 2))
                    .clicked() {
                    picked = Some(Some(choice));
                    ui.close();
                }
            }
        }).response.help("LIVE OUTPUT", format!(
            "physical playback pair for this session: {pairs} stereo pair(s) of channels on this device, {} total channels. mono output routes are not offered. the saved project and wav export keep the normal stereo mix.",
            pairs * 2));
    });
    picked
}

impl Studio {
    fn hardware_output_device(&self) -> Option<(cpal::DeviceId, usize)> {
        #[cfg(test)]
        if let Some(override_device) =
            TEST_HARDWARE_OUTPUT_DEVICE.with(|slot| slot.borrow().clone())
        {
            return Some(override_device);
        }
        let driver = self.driver.as_ref().or_else(|| self.parked_driver.as_ref().map(|driver| &driver.driver))?;
        let info = driver.info();
        let id = info.device_id.parse::<cpal::DeviceId>().ok()?;
        let backend_matches = matches!((self.backend, id.host()),
            (Backend::Alsa, cpal::HostId::Alsa) | (Backend::Jack, cpal::HostId::Jack));
        if !backend_matches { return None; }
        let pairs = usize::from(info.physical_output_channels) / 2;
        (pairs > 0).then_some((id, pairs))
    }

    fn set_hardware_output(&mut self, track: Option<u64>, pair: Option<usize>) {
        if self.recorder.is_some() || self.midi_take.is_some() || self.settings.calibration_job.is_some() {
            self.error = Some("stop recording before changing physical outputs".into());
            return;
        }
        let before_master = self.hardware_outputs.master;
        let before_device = self.hardware_outputs.device.clone();
        let before_tracks = self.hardware_outputs.tracks.clone();
        if let Some(pair) = pair {
            let Some((device, _)) = self.hardware_output_device().filter(|(_, pairs)| pair < *pairs) else {
                self.error = Some("the selected physical output pair is unavailable".into());
                return;
            };
            if self.hardware_outputs.device.as_ref().is_some_and(|current| current != &device) {
                self.error = Some("restore the saved output assignments to master before choosing a different device".into());
                return;
            }
            self.hardware_outputs.device = Some(device);
        }
        match (track, pair) {
            (Some(id), Some(pair)) => { self.hardware_outputs.tracks.insert(id, pair); }
            (Some(id), None) => { self.hardware_outputs.tracks.remove(&id); }
            (None, pair) => self.hardware_outputs.master = pair,
        }
        if self.hardware_outputs.tracks.is_empty() && self.hardware_outputs.master.is_none() {
            self.hardware_outputs.device = None;
        }
        if before_master != self.hardware_outputs.master
            || before_device != self.hardware_outputs.device
            || before_tracks != self.hardware_outputs.tracks
        {
            self.note_output_clock_reconfiguration("the physical output route changed.");
        }
        // An intentional physical destination change uses the ordinary
        // stopped graph replacement, so a fade cannot leak the old pair.
        self.restart_stream();
    }
}

#[cfg(test)]
mod physical_channel_tests {
    use super::*;

    const VIRTUAL_RATE: u32 = 48_000;

    fn fixture_graph() -> daw_engine::AudioGraph {
        let mut builder = GraphBuilder::new(VIRTUAL_RATE);
        for (id, left, right) in [(1, 0.125, -0.25), (2, 0.375, -0.5)] {
            builder.add_node(NodeSpec::audio(id, Source::Samples {
                frames: vec![StereoFrame { left, right }; VIRTUAL_RATE as usize * 3].into(),
                start_frame: 0,
            }));
        }
        builder.add_node(NodeSpec::master(MASTER_ID));
        builder.add_node(NodeSpec::returns(HARDWARE_OUTPUT_OFFSET + 1));
        builder.route(1, MASTER_ID, 1.0);
        builder.route(2, HARDWARE_OUTPUT_OFFSET + 1, 1.0);
        builder.add_hardware_output(1, HARDWARE_OUTPUT_OFFSET + 1);
        builder.build().unwrap()
    }

    fn fixture_capture(source: &CaptureSource, period: u32) -> Result<CaptureInput, String> {
        CaptureInput::open(source, InputChannelMap::Mono(4), VIRTUAL_RATE, period, Arc::new(RecordingMonitor::new()))
    }

    fn verify_mono_take(mut input: CaptureInput, expected: f32, backend: &str) {
        let root = PathBuf::from(std::env::var_os("RUSTY_095_ARTIFACTS").unwrap());
        let take = root.join(format!("{backend}-channel-5.wav"));
        if take.exists() { fs::remove_file(&take).unwrap(); }
        input.wait_ready().unwrap();
        let parts = input.prepare_take(&take, VIRTUAL_RATE, InputChannelMap::Mono(4), None).unwrap();
        let _ = arm_capture(&parts.clock);
        let deadline = Instant::now() + Duration::from_secs(3);
        while parts.clock.accepted_frames.load(Ordering::Acquire) < 2048 {
            assert!(Instant::now() < deadline, "The virtual input did not advance");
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
        assert!(samples.len() >= 2048 && samples.iter().all(|sample| (sample - expected).abs() < 0.0001));
    }

    fn wait_for_output(driver: &mut AudioDriver) {
        driver.controller().immediate(EngineCommand::Play).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while driver.telemetry().project_frame.load(Ordering::Acquire) < 4096 {
            assert!(Instant::now() < deadline, "The virtual output did not advance");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn h03_hardware_pairs_are_stereo_and_pair_zero_is_folded_once() {
        assert_eq!(hardware_pair_label(0), "out 1+2");
        assert_eq!(hardware_pair_label(2), "out 5+6");
        assert_eq!(first_listed_pair("to master"), 0, "a track route is not pair 0");
        assert_eq!(first_listed_pair("out 1+2"), 1, "master's default already names pair 0");
        assert_eq!(first_listed_pair("OUT 1+2"), 1);
    }

    #[test]
    fn hardware_routes_are_session_only_and_offline_keeps_its_stereo_mix() {
        let mut studio = Studio::with_sample_rate(VIRTUAL_RATE);
        studio.add_audio_track();
        let id = studio.selected_track.unwrap();
        let jack = jack_capture_source(5);
        studio.apply_track_input(id, InputChoice::Source {
            id: jack.saved_id().into_owned(), label: jack.label, channels: InputChannelMap::Mono(4),
        });
        let track = studio.project.tracks.iter().find(|track| track.id == id).unwrap();
        assert_eq!(studio.live_input_channels(track), InputChannelMap::Mono(4));
        assert_eq!(track.record_input_channels, RecordInputChannels::Stereo);
        studio.hardware_outputs.master = Some(1);
        studio.hardware_outputs.tracks.insert(id, 1);
        assert_eq!(studio.compiled_graph().unwrap().required_output_channels(), 4);
        assert_eq!(studio.compiled_graph_with_plugins(PluginGraphMode::Offline, false).unwrap().required_output_channels(), 1);
    }

    #[test]
    #[ignore = "requires isolated five-channel ALSA fixed-width file PCMs"]
    fn private_alsa_five_channels_preserve_channel_identity() {
        let path = std::env::var("ALSA_CONFIG_PATH").unwrap();
        assert!(path.contains("virtual-095"));
        let ambiguous = alsa_capture_source(daw_engine::driver::DeviceChoice {
            id: cpal::DeviceId::new(cpal::HostId::Alsa, "odd_095"), label: "convertible ALSA alias".into(),
        }, VIRTUAL_RATE);
        assert_eq!(ambiguous.channels, 2);
        assert!(InputChannelMap::default().supported_by(ambiguous.channels));
        assert!(fixture_capture(&ambiguous, 1024).is_err());
        let output = cpal::DeviceId::new(cpal::HostId::Alsa, "observed_095");
        let config = DriverConfig {
            backend_preference: Backend::Alsa, device_id: Some(output.clone()),
            buffer_frames: 1024, promote_realtime: false, ..DriverConfig::default()
        };
        let mut driver = AudioDriver::start(fixture_graph(), &config).unwrap();
        assert_eq!(driver.info().physical_output_channels, 5);
        assert_eq!(driver.info().device_id, output.to_string());
        wait_for_output(&mut driver);
        drop(driver);
        let id = cpal::DeviceId::new(cpal::HostId::Alsa, "injected_095");
        let channels = daw_engine::driver::alsa_input_channels(&id, VIRTUAL_RATE).unwrap();
        assert_eq!(channels, 5);
        let capture = CaptureSource { id, label: "isolated ALSA capture".into(), channels };
        verify_mono_take(fixture_capture(&capture, 1024).unwrap(), 0.625, "alsa");
        let stale = DriverConfig {
            device_id: Some(cpal::DeviceId::new(cpal::HostId::Alsa, "removed_095")), ..config
        };
        assert!(AudioDriver::start(fixture_graph(), &stale).err().unwrap().to_string().contains("removed_095"));
    }

    #[test]
    #[ignore = "requires a private numbered JACK graph, a five-port witness, and the compiled Rusty control helper"]
    fn private_jack_five_channels_and_reduced_width_are_strict() {
        let server = std::env::var("JACK_DEFAULT_SERVER").unwrap();
        assert!(server.starts_with("rusty095-"));
        let width: usize = std::env::var("RUSTY_095_JACK_WIDTH").unwrap().parse().unwrap();
        let helper = std::env::var_os("RUSTY_095_APP").unwrap();
        daw_engine::driver::set_jack_control_executable(helper.into());
        let captures = Studio::discover_capture_devices(Backend::Jack, VIRTUAL_RATE).unwrap();
        let capture = &captures[0];
        assert_eq!(capture.channels, width);
        let config = DriverConfig { backend_preference: Backend::Jack, promote_realtime: false, ..DriverConfig::default() };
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
            assert!(std::process::Command::new(&connect).args(["connect", source, sink]).status().unwrap().success());
        };
        for channel in 0..5 {
            link(&format!("rusty095_witness:signal_{channel}"), &format!("cpal_client_{pid}_in:in_{channel}"));
            link(&format!("cpal_client_{pid}_out:out_{channel}"), &format!("rusty095_witness:observe_{channel}"));
        }
        wait_for_output(&mut driver);
        verify_mono_take(input, 0.625, "jack");
    }
}
