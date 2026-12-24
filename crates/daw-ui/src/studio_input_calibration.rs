// SPDX-License-Identifier: GPL-3.0-or-later
use daw_engine::LiveClockSnapshot;

const CALIBRATION_FILE: &str = "input-calibration.json";
const MAX_INPUT_OFFSET_MS: i64 = 500;
const PROBE_CODE: [f32; 31] = [
    1., 1., 1., 1., 1., -1., -1., -1., 1., 1., -1., 1., 1., 1., -1., 1., -1., 1., -1., -1., -1.,
    -1., 1., -1., -1., 1., -1., 1., 1., -1., -1.,
];

#[derive(Clone, Copy, Default)]
struct InputCalibration {
    measured: Option<i64>,
    reported: Option<i64>,
    manual: Option<i64>,
}

impl InputCalibration {
    fn offset(self) -> Option<i64> {
        self.manual.or(self.measured)
    }

    fn for_rate(self, rate: u32) -> Self {
        let limit = input_offset_limit(rate);
        Self {
            measured: self.measured.filter(|v| (0..=limit).contains(v)),
            reported: self
                .reported
                .filter(|v| (0..=i64::from(rate) * 2).contains(v)),
            manual: self.manual.filter(|v| (-limit..=limit).contains(v)),
        }
    }
}

type InputCalibrations = BTreeMap<String, InputCalibration>;

fn input_offset_limit(rate: u32) -> i64 {
    i64::from(rate) * MAX_INPUT_OFFSET_MS / 1000
}

fn calibration_rate(key: &str) -> Option<u32> {
    let (_, _, _, rate, _, _): (String, String, String, u32, u32, Option<String>) =
        serde_json::from_str(key).ok()?;
    (rate > 0).then_some(rate)
}

fn load_input_calibrations(dir: Option<&Path>) -> InputCalibrations {
    let Some(entries) = read_pref(dir, CALIBRATION_FILE)
        .and_then(|text| serde_json::from_str::<BTreeMap<String, serde_json::Value>>(&text).ok())
    else {
        return BTreeMap::new();
    };
    entries
        .into_iter()
        .filter_map(|(key, value)| {
            let rate = calibration_rate(&key)?;
            let entry = InputCalibration {
                measured: value["measured"].as_i64(),
                reported: value["reported"].as_i64(),
                manual: value["manual"].as_i64(),
            }
            .for_rate(rate);
            entry.offset().is_some().then_some((key, entry))
        })
        .collect()
}

fn calibration_key(
    source: &CaptureSource,
    channels: InputChannelMap,
    driver: &AudioDriver,
    buffer_frames: u32,
) -> Option<String> {
    let observed_buffer = driver
        .telemetry()
        .health
        .last_buffer_frames
        .load(Ordering::Relaxed);
    calibration_key_for_output(
        source,
        channels,
        driver.info(),
        observed_buffer,
        buffer_frames,
    )
}

fn calibration_key_for_output(
    source: &CaptureSource,
    channels: InputChannelMap,
    info: &daw_engine::DriverInfo,
    observed_buffer: u32,
    buffer_frames: u32,
) -> Option<String> {
    if info.device_id.is_empty() {
        return None;
    }
    let buffer = if info.backend == "Jack" {
        if observed_buffer > 0 {
            observed_buffer
        } else {
            info.jack_buffer_frames_at_open?
        }
    } else {
        buffer_frames
    };
    if buffer == 0 {
        return None;
    }
    // Keep the original six-field preference key. The route qualifier
    // disambiguates JACK servers and, for newly raised 44.1 kHz Pulse
    // periods, separates old offsets from measurements at the new latency.
    // Use the stable request, since actual Pulse callback lengths vary.
    let route_qualifier = match info.backend.as_str() {
        "Jack" => Some(std::env::var("JACK_DEFAULT_SERVER").unwrap_or_default()),
        "PulseAudio" if info.sample_rate == 44_100 => info
            .requested_fixed_buffer_frames
            .filter(|&requested| requested > buffer)
            .map(|requested| format!("pulse-output:{requested}")),
        _ => None,
    };
    Some(input_route_key(
        &source.id,
        channels,
        &info.device_id,
        info.sample_rate,
        buffer,
        route_qualifier.as_deref(),
    ))
}

fn input_route_key(
    input: &cpal::DeviceId,
    channels: InputChannelMap,
    output_id: &str,
    rate: u32,
    buffer: u32,
    route_qualifier: Option<&str>,
) -> String {
    serde_json::json!([
        input.to_string(),
        channels.label(),
        output_id,
        rate,
        buffer,
        route_qualifier
    ])
    .to_string()
}

fn uses_default_audio_route(source: &CaptureSource, info: &daw_engine::DriverInfo) -> bool {
    matches!(source.id.host(), cpal::HostId::Alsa | cpal::HostId::Jack)
        || matches!(info.backend.as_str(), "Alsa" | "Jack")
}

fn input_offset_for_output(
    settings: &AppSettings,
    source: &CaptureSource,
    channels: InputChannelMap,
    info: &daw_engine::DriverInfo,
    observed_buffer: u32,
    buffer_frames: u32,
) -> Option<i64> {
    let key = calibration_key_for_output(source, channels, info, observed_buffer, buffer_frames)?;
    if uses_default_audio_route(source, info)
        && !settings.confirmed_input_calibrations.contains(&key)
    {
        return None;
    }
    settings.input_calibrations.get(&key)?.offset()
}

fn project_frame_at_capture(clock: LiveClockSnapshot, time_ns: u64) -> i64 {
    // The sample timestamp already excludes backend-reported input age. Do not
    // use Live MIDI's additional look-ahead or subtract output delay here.
    let project_frame = i64::try_from(clock.project_frame).unwrap_or(i64::MAX);
    project_frame.saturating_add(clock.clock.offset_at(time_ns, 0))
}

#[derive(Clone, Copy)]
struct CalibratedTake {
    clock: LiveClockSnapshot,
    offset: i64,
}

impl CalibratedTake {
    fn start(self, first_input_ns: u64) -> i64 {
        project_frame_at_capture(self.clock, first_input_ns).saturating_sub(self.offset)
    }
}

struct CalibrationJob {
    result: std::sync::mpsc::Receiver<Result<(String, i64, i64), String>>,
    cancelled: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for CalibrationJob {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn latency_probe(rate: u32) -> Vec<f32> {
    // Below -18 dBFS, short signed sequence to distinguish the probe from
    // unrelated noises, and shaped at chip edges to limit bandwidth.
    let chip = (rate / 6_000).max(4) as usize;
    PROBE_CODE
        .iter()
        .flat_map(|&sign| {
            (0..chip).map(move |i| {
                let phase = (i as f32 + 0.5) * std::f32::consts::PI / chip as f32;
                0.125 * sign * phase.sin()
            })
        })
        .collect()
}

fn probe_peak(samples: &[StereoFrame], probe: &[f32], first: usize, last: usize) -> Option<usize> {
    let last = last.min(samples.len().checked_sub(probe.len())?);
    let probe_power = probe.iter().map(|value| value * value).sum::<f32>();
    let mut best = None;
    let mut best_score = 0.64;
    for i in first..=last {
        let span = &samples[i..i + probe.len()];
        for channel in [
            |frame: &StereoFrame| frame.left,
            |frame: &StereoFrame| frame.right,
        ] {
            let (dot, power) =
                span.iter()
                    .zip(probe)
                    .fold((0.0, 0.0), |(dot, power), (frame, pattern)| {
                        let sample = channel(frame);
                        (dot + sample * pattern, power + sample * sample)
                    });
            if power > probe_power * 0.0001 {
                let score = dot * dot / (probe_power * power);
                if score > best_score {
                    best_score = score;
                    best = Some(i);
                }
            }
        }
    }
    best
}

fn measure_probe_delay(
    samples: &[StereoFrame],
    probe: &[f32],
    expected: [i64; 3],
    rate: u32,
) -> Result<i64, String> {
    let min_lag = -i64::from(rate / 100);
    let max_lag = input_offset_limit(rate);
    let mut offsets = [0; 3];
    for (offset, expected) in offsets.iter_mut().zip(expected) {
        let first = expected.saturating_add(min_lag).max(0) as usize;
        let last = expected.saturating_add(max_lag).max(0) as usize;
        let peak = probe_peak(samples, probe, first, last)
            .ok_or("no clear loopback signal. check the cable, input selection and level.")?;
        *offset = peak as i64 - expected;
    }
    offsets.sort_unstable();
    if offsets[2] - offsets[0] > i64::from(rate * 3 / 1000) || offsets[1] < -i64::from(rate / 1000)
    {
        return Err("the loopback delays varied. check the audio route and measure again.".into());
    }
    Ok(offsets[1].max(0))
}

fn measure_input_latency(
    source: &CaptureSource,
    channels: InputChannelMap,
    config: &DriverConfig,
    recovery: &(Option<daw_engine::driver::JackRoute>, Option<daw_engine::driver::JackRoute>),
    cancelled: &AtomicBool,
) -> Result<(String, i64, i64), String> {
    let mut config = config.clone();
    if config.backend_preference == Backend::Jack {
        config.sample_rate = daw_engine::driver::jack_sample_rate()
            .ok_or("the jack server is unavailable. restart jack and try again.")?;
    }
    let rate = config.sample_rate;
    let probe = latency_probe(rate);
    let starts = [rate, rate * 8 / 5, rate * 11 / 5].map(|frame| frame as usize);
    let mut signal = vec![StereoFrame::ZERO; starts[2] + probe.len()];
    for start in starts {
        for (frame, &value) in signal[start..].iter_mut().zip(&probe) {
            *frame = StereoFrame {
                left: value,
                right: value,
            };
        }
    }
    // A private graph on the same backend/device selection path as normal
    // playback. It contains neither project audio nor any monitor node.
    let mut graph = GraphBuilder::new(rate);
    graph.add_node(NodeSpec::master(MASTER_ID));
    graph.add_node(NodeSpec::audio(
        1,
        Source::Samples {
            frames: signal.into(),
            start_frame: 0,
        },
    ));
    graph.route(1, MASTER_ID, 1.0);
    let graph = graph
        .build()
        .map_err(|error| format!("build test signal: {error:?}"))?;
    let mut driver = AudioDriver::start(graph, &config).map_err(|error| error.to_string())?;
    if let Some(previous) = &recovery.0 {
        let actual = driver.info().jack_route.as_ref().ok_or("cannot reopen the previous jack playback route")?;
        actual.restore(previous, false)?;
    }
    if !driver
        .info()
        .backend
        .eq_ignore_ascii_case(backend_key(config.backend_preference))
    {
        return Err(
            "the requested output driver is unavailable. restart audio and try again.".into(),
        );
    }
    let mut input = CaptureInput::open(
        source,
        channels,
        rate,
        config.buffer_frames,
        Arc::new(RecordingMonitor::new()),
    )?;
    input.stream.restore_jack_route(recovery.1.as_ref())?;
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err("measurement cancelled".into());
        }
        if input.poll_ready()? {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let telemetry = Arc::clone(driver.telemetry());
    let baseline_errors = telemetry.health.stream_errors.load(Ordering::Relaxed);
    let initial_key = calibration_key(source, channels, &driver, config.buffer_frames)
        .ok_or("the audio backend did not identify this route.")?;
    let _ = arm_capture(&input.clock);
    driver
        .controller()
        .immediate(EngineCommand::Play)
        .map_err(|_| "cannot start the test signal")?;
    let end_frame = u64::from(rate) * 29 / 10;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut samples = Vec::with_capacity(rate as usize * 4);
    let mut anchors = [None; 3];
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err("measurement cancelled".into());
        }
        input.poll_ready()?;
        while !input.consumer.is_empty() && samples.len() < samples.capacity() {
            if let Ok(frame) = input.consumer.pop() {
                samples.push(frame);
            }
        }
        if let Some(clock) = telemetry.live_clock() {
            for (anchor, start) in anchors.iter_mut().zip(starts) {
                if anchor.is_none() && clock.project_frame >= start as u64 {
                    *anchor = Some(clock);
                }
            }
            if clock.project_frame >= end_frame && samples.len() >= (rate as usize * 28 / 10) {
                break;
            }
        }
        if Instant::now() >= deadline || samples.len() == samples.capacity() {
            return Err(
                "the test signal did not finish. check the input and output streams.".into(),
            );
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if telemetry.health.stream_errors.load(Ordering::Relaxed) != baseline_errors
        || input.dropped.load(Ordering::Relaxed) != 0
        || input.clock.xruns.load(Ordering::Relaxed) != 0
    {
        return Err("the audio streams lost samples. measure again.".into());
    }
    let first = input.clock.first_capture.load(Ordering::Acquire);
    if first == u64::MAX {
        return Err("no input arrived during the test signal.".into());
    }
    let capture_ns = input.clock.live_origin_ns.saturating_add(first);
    let mut expected = [0; 3];
    for ((frame, anchor), start) in expected.iter_mut().zip(anchors).zip(starts) {
        let clock = anchor.ok_or("the output clock lost the test signal")?;
        *frame = start as i64 - project_frame_at_capture(clock, capture_ns);
    }
    let key = calibration_key(source, channels, &driver, config.buffer_frames)
        .ok_or("the audio backend did not identify this route.")?;
    if initial_key != key {
        return Err("the audio route changed during the loopback. measure it again.".into());
    }
    let predicted_us = telemetry
        .predicted_playback_delay_us
        .load(Ordering::Relaxed);
    drop(driver);
    drop(input);
    let measured = measure_probe_delay(&samples, &probe, expected, rate)?;
    Ok((
        key,
        measured,
        ns_to_frames(predicted_us * 1_000, rate) as i64,
    ))
}

impl Studio {
    fn input_offset(
        &self,
        source: &CaptureSource,
        channels: InputChannelMap,
        driver: &AudioDriver,
    ) -> Option<i64> {
        if self.hardware_outputs.master.is_some() {
            return None;
        }
        let observed_buffer = driver
            .telemetry()
            .health
            .last_buffer_frames
            .load(Ordering::Relaxed);
        input_offset_for_output(
            &self.settings,
            source,
            channels,
            driver.info(),
            observed_buffer,
            self.buffer_frames,
        )
    }

    fn write_input_calibration(
        &mut self,
        key: String,
        entry: InputCalibration,
    ) -> Result<(), String> {
        let rate = calibration_rate(&key).ok_or("the calibration route has no sample rate.")?;
        let entry = entry.for_rate(rate);
        let mut entries = self.settings.input_calibrations.clone();
        if entry.offset().is_none() {
            entries.remove(&key);
        } else {
            entries.insert(key.clone(), entry);
        }
        if let Some(dir) = self.settings.config_dir.as_ref() {
            let json = entries.iter().map(|(key, entry)| (key, serde_json::json!({
                "measured": entry.measured, "reported": entry.reported, "manual": entry.manual,
            }))).collect::<BTreeMap<_, _>>();
            let content = serde_json::to_vec_pretty(&json).map_err(|error| error.to_string())?;
            fs::create_dir_all(dir).map_err(|error| error.to_string())?;
            atomic_save_project(&dir.join(CALIBRATION_FILE), &content)?;
        }
        self.settings.input_calibrations = entries;
        if entry.offset().is_some() {
            self.settings.confirmed_input_calibrations.insert(key);
        } else {
            self.settings.confirmed_input_calibrations.remove(&key);
        }
        Ok(())
    }

    /// Store a manual latency offset for the external instrument's return
    /// input. The regular recording path reads it with the other input
    /// calibrations, so an external synth's audio lines up with its MIDI.
    fn apply_manual_input_offset(&mut self, source_id: &str, offset_ms: f32, track_id: u64) {
        let Some((info, observed_buffer)) = self.driver.as_ref().map(|driver| {
            (
                driver.info().clone(),
                driver.telemetry().health.last_buffer_frames.load(Ordering::Relaxed),
            )
        }) else {
            self.error = Some("start the audio engine before aligning an external return".into());
            return;
        };
        let Some(Ok(sources)) = self.input_devices_snapshot() else {
            self.error = Some("input devices are still being discovered".into());
            return;
        };
        let Some(source) = sources.iter().find(|source| source.saved_id() == source_id) else {
            self.error = Some(format!("external return input not found: {source_id}"));
            return;
        };
        let channels = self.project.tracks.iter()
            .find(|track| track.id == track_id)
            .map_or(InputChannelMap::default(), |track| self.live_input_channels(track))
            .for_source(source.channels);
        let buffer_frames = self.buffer_frames;
        let Some(key) = calibration_key_for_output(
            source,
            channels,
            &info,
            observed_buffer,
            buffer_frames,
        ) else {
            self.error = Some("cannot key this external return route".into());
            return;
        };
        let frames = (f64::from(info.sample_rate) * f64::from(offset_ms) / 1000.0).round() as i64;
        let previous = self.settings.input_calibrations.get(&key).copied().unwrap_or_default();
        let entry = InputCalibration {
            manual: (frames != 0).then_some(frames),
            ..previous
        };
        if let Err(error) = self.write_input_calibration(
            key,
            entry,
        ) {
            self.error = Some(format!("save external return offset: {error}"));
        }
    }

    fn begin_input_calibration(&mut self, source: CaptureSource, channels: InputChannelMap) {
        if self.playing
            || self.recorder.is_some()
            || self.midi_take.is_some()
            || self.any_audio_input_wanted()
            || self.settings.calibration_job.is_some()
        {
            return;
        }
        if self.audio_health.lost_device.is_some() || self.audio_health.missing_jack_capture.is_some() {
            self.settings.calibration_status = Some("wait for the selected route to return before measuring".into());
            return;
        }
        let recovery = (
            self.audio_health.jack_output_to_restore.clone(),
            self.selected_track.and_then(|id| self.audio_health.jack_capture_to_restore.get(&id)).cloned(),
        );
        let mut config = self.driver_config();
        if self.backend != Backend::Jack && self.follows_stream_rate() {
            config.sample_rate = self.play_sample_rate();
        }
        self.input_probes.clear();
        self.drop_all_drivers();
        let (sender, result) = std::sync::mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = Arc::clone(&cancelled);
        match std::thread::Builder::new()
            .name("rusty-input-calibration".into())
            .spawn(move || {
                let measurement =
                    measure_input_latency(&source, channels, &config, &recovery, &worker_cancelled);
                let _ = sender.send(measurement);
            }) {
            Ok(worker) => {
                self.settings.calibration_job = Some(CalibrationJob {
                    result,
                    cancelled,
                    worker: Some(worker),
                })
            }
            Err(error) => {
                self.output_warm_attempted = false;
                self.settings.calibration_status = Some(error.to_string());
            }
        }
    }

    fn poll_input_calibration(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.settings.calibration_job else {
            return;
        };
        let result = match job.result.try_recv() {
            Ok(outcome) => outcome,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("measurement ended unexpectedly".into())
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(50));
                return;
            }
        };
        let stopped = job.cancelled.load(Ordering::Acquire);
        self.settings.calibration_job = None;
        self.output_warm_attempted = false;
        if self.error.as_deref().is_some_and(|message| {
            matches!(
                message,
                "finish the latency measurement before playing"
                    | "finish the latency measurement before recording"
            )
        }) {
            self.error = None;
        }
        ctx.request_repaint();
        self.settings.calibration_status = Some(if stopped {
            "measurement cancelled".into()
        } else {
            match result.and_then(|(key, measured, reported)| {
                let manual = self
                    .settings
                    .input_calibrations
                    .get(&key)
                    .and_then(|entry| entry.manual);
                self.write_input_calibration(
                    key,
                    InputCalibration {
                        measured: Some(measured),
                        reported: Some(reported),
                        manual,
                    },
                )
            }) {
                Ok(()) => "loopback measured".into(),
                Err(error) => error,
            }
        });
    }

    fn cancel_input_calibration(&self) {
        if let Some(job) = &self.settings.calibration_job {
            job.cancelled.store(true, Ordering::Release);
        }
    }

    fn settings_input_calibration(&mut self, ui: &mut egui::Ui) {
        eg_group_row(ui, "recording latency", None);
        if self.hardware_outputs.master.is_some() {
            ui.label("select out 1–2 on master to measure or apply an input offset.");
            return;
        }
        if self.settings.calibration_job.is_some() {
            ui.label("measuring the loopback…");
            if eg_key(
                ui,
                "cancel_latency_probe",
                Vec2::new(96.0, 28.0),
                "CANCEL",
                false,
                EgKeyStyle::Toggle,
            )
            .help(
                "CANCEL",
                "stop the test signal and reopen the normal audio route.",
            )
            .clicked()
            {
                self.cancel_input_calibration();
            }
            return;
        }
        if let Some(status) = &self.settings.calibration_status {
            ui.label(status);
        }
        self.capture_device_cache();
        let selected = if self
            .project
            .tracks
            .iter()
            .any(|track| self.selected_track == Some(track.id) && track.input_tap.is_some())
        {
            Err("select a track with a hardware recording input to calibrate it.".into())
        } else {
            self.track_capture_settings(self.selected_track)
                .map(|(source, channels)| (source.clone(), channels))
        };
        if let Ok((source, channels)) = selected {
            ui.label(format!("{} · {}", source.label, channels.label()));
            let driver = self
                .driver
                .as_ref()
                .or_else(|| self.parked_driver.as_ref().map(|p| &p.driver));
            if let Some(driver) = driver
                && let Some(key) = calibration_key(&source, channels, driver, self.buffer_frames)
            {
                let info = driver.info();
                let rate = info.sample_rate;
                ui.label(format!("{} · {} · {} Hz", info.backend, info.device, rate));
                let mut entry = self
                    .settings
                    .input_calibrations
                    .get(&key)
                    .copied()
                    .unwrap_or_default();
                let display = |offset: i64| {
                    format!(
                        "{offset} frames ({:.2} ms)",
                        offset as f64 * 1000.0 / f64::from(rate)
                    )
                };
                if let (Some(measured), Some(reported)) = (entry.measured, entry.reported) {
                    ui.label(format!(
                        "loopback {} · backend output estimate {}",
                        display(measured),
                        display(reported)
                    ));
                }
                let editable = !self.playing && self.recorder.is_none() && self.midi_take.is_none();
                if uses_default_audio_route(&source, info)
                    && entry.offset().is_some()
                    && !self.settings.confirmed_input_calibrations.contains(&key)
                {
                    let confirm = ui.add_enabled_ui(editable, |ui| {
                        eg_key(ui, "confirm_default_calibration", Vec2::new(162.0, 28.0), "USE SAVED OFFSET", false, EgKeyStyle::Toggle)
                            .help("USE SAVED OFFSET", "confirm the same physical route is connected behind this alsa or jack default.")
                            .clicked()
                    }).inner;
                    if confirm {
                        self.settings
                            .confirmed_input_calibrations
                            .insert(key.clone());
                    }
                }
                ui.add_enabled_ui(editable, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let mut manual = entry.manual.is_some();
                        let toggled = ui.checkbox(&mut manual, "manual input offset")
                            .help("MANUAL INPUT OFFSET", "override the measured offset for this route. positive values move input earlier.").changed();
                        let mut value = entry.offset().unwrap_or(0);
                        let limit = input_offset_limit(rate);
                        let edited = ui.add_enabled(manual, egui::DragValue::new(&mut value).range(-limit..=limit).suffix(" frames"))
                            .help("OFFSET FRAMES", "signed sample frames at the displayed rate.").changed();
                        if toggled || edited {
                            entry.manual = manual.then_some(value);
                            if let Err(error) = self.write_input_calibration(key, entry) {
                                self.settings.calibration_status = Some(error);
                            }
                        }
                    });
                });
            }
            let armed = self.any_audio_input_wanted();
            let idle =
                !self.playing && self.recorder.is_none() && self.midi_take.is_none() && !armed;
            if armed {
                ui.label("disarm the audio tracks and turn mon off for the loopback test.");
            } else {
                ui.label("connect a line output to the selected input at a safe level, then measure while stopped.");
            }
            if ui.add_enabled_ui(idle, |ui| {
                let button = eg_key(ui, "measure_input_latency", Vec2::new(156.0, 28.0), "MEASURE LATENCY", false, EgKeyStyle::Toggle)
                    .help("MEASURE LATENCY", "play short test pulses on an isolated audio path and measure their return.");
                self.settings_anchor(ui, "measure latency", button.rect);
                button.clicked()
            }).inner {
                self.settings.calibration_status = None;
                self.begin_input_calibration(source, channels);
            }
        } else if let Err(error) = selected {
            ui.label(error);
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod input_calibration_tests {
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
    fn manual_and_measured_preferences_survive_restart_and_follow_the_route() {
        let dir =
            std::env::temp_dir().join(format!("rusty-calibration-prefs-{}", std::process::id()));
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
        let dir =
            std::env::temp_dir().join(format!("rusty-calibrated-take-{}", std::process::id()));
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
            atomic_save_project(&path_project, &serde_json::to_vec(&studio.project).unwrap())
                .unwrap();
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
}
