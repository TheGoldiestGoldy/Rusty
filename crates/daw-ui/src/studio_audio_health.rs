// SPDX-License-Identifier: GPL-3.0-or-later
// Audio stream health on the UI side (maturity 4): the buffer-size setting,
// the xrun counter and log, the "audio engine stopped" banner after a caught
// panic, device loss and its return, and the background sample-rate probe
// that replaced the per-Play `pactl` call. The audio thread only sets
// atomics (daw_engine::health); everything that logs or allocates is here.

/// Buffer sizes offered in Audio / MIDI devices.
const AUDIO_BUFFER_SIZES: [u32; 7] = [32, 64, 128, 256, 512, 1024, 2048];
/// How often the background probe re-reads devices and the server rate.
const DEVICE_PROBE_INTERVAL: Duration = Duration::from_secs(2);
const JACK_ROUTE_PROBE_INTERVAL: Duration = Duration::from_millis(400);

fn audio_buffer_path() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
        .join(".config/rustie/audio-buffer-frames")
}

/// The saved buffer size, or 128 when unset or invalid.
fn load_buffer_frames(path: &Path) -> u32 {
    saved_buffer_frames(path).unwrap_or(128)
}

fn saved_buffer_frames(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()
        .and_then(|text| text.trim().parse().ok())
        .filter(|frames| AUDIO_BUFFER_SIZES.contains(frames))
}

fn save_buffer_frames(path: &Path, frames: u32) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs::write(path, format!("{frames}\n")).map_err(|e| e.to_string())
}

/// One buffer's latency in milliseconds.
fn buffer_latency_ms(frames: u32, rate: u32) -> f32 {
    frames as f32 * 1000.0 / rate.max(1) as f32
}

// A raw integer-only PCM cannot accept the engine’s float stream. Offer
// ALSA conversion only as an explicit change to the same named card and PCM.
fn matching_plughw(id: &cpal::DeviceId) -> Option<cpal::DeviceId> {
    let address = id.id().strip_prefix("hw:CARD=")?;
    let (card, device) = address.split_once(",DEV=")?;
    if id.host() != cpal::HostId::Alsa || card.is_empty() || card.parse::<u32>().is_ok() {
        return None;
    }
    let device = device.parse::<u32>().ok()?;
    Some(cpal::DeviceId::new(cpal::HostId::Alsa, format!("plughw:CARD={card},DEV={device}")))
}

fn playback_route_status(backend: &str, route: Option<&daw_engine::driver::JackRoute>) -> String {
    if backend == "Jack" && route.is_none_or(|route| route.unpatched_channels() > 0) {
        "transport running".into()
    } else {
        format!("playing through {backend}")
    }
}

/// What the background probe found.
#[derive(Default)]
struct DeviceProbe {
    jack_destination: Option<String>,
    jack_capture_channels: Option<usize>,
    outputs: Option<(Backend, Vec<daw_engine::driver::DeviceChoice>)>,
    /// The sound server's rate (PulseAudio/PipeWire), when it could be read.
    server_rate: Option<u32>,
    #[cfg(feature = "native-pipewire")]
    pipewire_reachable: Option<bool>,
    returned_output: Option<cpal::DeviceId>,
    returned_capture: Option<daw_engine::driver::JackRoute>,
    pending_output: Option<(Arc<daw_engine::EngineTelemetry>, daw_engine::driver::JackGraph)>,
    output_loss: Option<Arc<daw_engine::EngineTelemetry>>,
}

#[derive(Clone)]
struct LostOutput {
    id: Option<cpal::DeviceId>,
    label: String,
    backend: Backend,
    jack_route: Option<daw_engine::driver::JackRoute>,
}

/// UI-side audio health state.
#[derive(Default)]
struct AudioHealthState {
    jack_destination: Option<String>,
    /// Xruns already logged for the current stream.
    logged_xruns: u64,
    logged_gaps: u64,
    /// Commands the engine's queues dropped, already reported.
    logged_dropped: u64,
    /// Telemetry identity, so a new stream restarts the log count.
    stream: usize,
    /// Set after a caught render panic until the user restarts audio.
    engine_failed: bool,
    /// The output that disappeared; cleared when it is back.
    lost_device: Option<LostOutput>,
    pinned_output: Option<cpal::DeviceId>,
    jack_output_to_restore: Option<daw_engine::driver::JackRoute>,
    missing_jack_capture: Option<daw_engine::driver::JackRoute>,
    jack_capture_to_restore: HashMap<u64, daw_engine::driver::JackRoute>,
    outputs: Vec<daw_engine::driver::DeviceChoice>,
    probe: Option<std::sync::mpsc::Receiver<DeviceProbe>>,
    probed_at: Option<Instant>,
    /// Latest server rate from the probe; Play uses it instead of `pactl`.
    server_rate: Option<u32>,
    #[cfg(feature = "native-pipewire")]
    pipewire_reachable: bool,
}

impl Studio {
    fn audio_take_active(&self) -> bool {
        self.recorder.is_some() || self.midi_take.is_some() || self.session_performance.is_some()
    }

    fn driver_config(&self) -> DriverConfig {
        DriverConfig {
            sample_rate: self.sample_rate,
            backend_preference: self.backend,
            buffer_frames: self.buffer_frames,
            #[cfg(feature = "native-pipewire")]
            pipewire: self.pipewire.clone(),
            device_id: self.hardware_outputs.device.clone()
                .or_else(|| self.audio_health.pinned_output.clone()).or_else(|| {
                if self.backend == Backend::Jack && self.audio_health.jack_output_to_restore.is_some() {
                    Some(cpal::DeviceId::new(cpal::HostId::Jack, "output"))
                } else if self.backend == Backend::Alsa {
                    self.settings.alsa_output.clone()
                } else {
                    None
                }
            }),
            ..DriverConfig::default()
        }
    }

    /// The rate for the next stream: the rate chosen in Settings > AUDIO, or
    /// (AUTO) the sound server's rate. Uses the background probe's latest
    /// reading; only falls back to asking the server directly when nothing
    /// has been probed yet. JACK always runs at the server's rate.
    fn play_sample_rate(&mut self) -> u32 {
        if self.backend == Backend::Jack
            && let Some(rate) = daw_engine::driver::jack_sample_rate()
        {
            return rate;
        }
        if self.backend != Backend::Jack
            && let Some(rate) = self.settings.preferred_sample_rate
        {
            return rate;
        }
        match self.audio_health.server_rate {
            Some(rate) => rate,
            None => {
                let rate = Self::negotiate_sample_rate();
                self.audio_health.server_rate = Some(rate);
                rate
            }
        }
    }

    /// True when each new stream picks its rate through `play_sample_rate`:
    /// PulseAudio and JACK follow their server. ALSA follows a fixed rate
    /// chosen in Settings, or keeps the current rate on AUTO.
    fn follows_stream_rate(&self) -> bool {
        match self.backend {
            Backend::PulseAudio | Backend::Jack | Backend::PipeWire => true,
            _ => self.settings.preferred_sample_rate.is_some(),
        }
    }

    fn set_buffer_frames(&mut self, frames: u32) {
        #[cfg(feature = "native-pipewire")]
        let selecting_fixed = self.backend == Backend::PipeWire && !self.pipewire.fixed_quantum;
        #[cfg(not(feature = "native-pipewire"))]
        let selecting_fixed = false;
        if (frames == self.buffer_frames && !selecting_fixed) || !AUDIO_BUFFER_SIZES.contains(&frames) || self.settings.calibration_job.is_some() {
            return;
        }
        if self.audio_take_active() {
            self.error = Some("finish the take before changing the buffer size".into());
            return;
        }
        self.input_probes.clear();
        self.buffer_frames = frames;
        #[cfg(feature = "native-pipewire")]
        { self.pipewire.fixed_quantum = true; }
        if let Err(error) = save_buffer_frames(&audio_buffer_path(), frames) {
            self.error = Some(format!("could not save the buffer size: {error}"));
        }
        // Only the stream restarts; the project and graph stay as they are.
        self.drop_all_drivers();
        self.restart_for_edit();
        self.status = format!("buffer {frames} frames ({:.1} ms)",
            buffer_latency_ms(frames, self.sample_rate));
    }

    /// Follow the sound server to a new rate. Media decoded at the old rate
    /// is kept (one previous rate only) and reused if the rate comes back.
    fn switch_sample_rate(&mut self, rate: u32) {
        if rate == self.sample_rate {
            return;
        }
        let old = std::mem::replace(&mut self.sample_rate, rate);
        let current = std::mem::take(&mut self.media);
        self.media = match self.media_other_rate.take() {
            Some((cached, media)) if cached == rate => media,
            _ => HashMap::new(),
        };
        self.media_other_rate = Some((old, current));
    }

    /// Finalize a Session capture on the dead stream before probing the Pulse
    /// AUTO rate or restarting its output clock. The closures keep this order
    /// testable without querying or opening a live audio device.
    fn restart_after_pulse_auto_stall(
        &mut self,
        negotiate_rate: impl FnOnce(&Self) -> u32,
        restart: impl FnOnce(&mut Self),
    ) -> (bool, bool) {
        let had_session_take = self.session_performance.is_some();
        let (previous_error, publication_error) = if had_session_take {
            let previous_error = self.error.take();
            self.drop_all_drivers();
            (previous_error, self.error.take())
        } else {
            (None, None)
        };
        let rate = negotiate_rate(self);
        if rate == self.sample_rate {
            if had_session_take {
                self.error = publication_error.or(previous_error);
            }
            return (false, had_session_take);
        }
        // Keep a new publication error across restart, which clears prior UI errors.
        self.audio_health.server_rate = Some(rate);
        self.status = "audio clock changed: rebuilding graph at new rate".into();
        restart(self);
        if let Some(publication_error) = publication_error {
            self.error = Some(match self.error.take() {
                Some(restart_error) => format!("{publication_error}; audio restart: {restart_error}"),
                None => publication_error,
            });
        }
        (true, had_session_take)
    }

    /// Audio-device controls in the devices panel.
    fn audio_output_controls(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("AUDIO OUTPUT").size(11.0).color(STUDIO_DIM));
        let mut frames = self.buffer_frames;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("BUFFER").size(10.0).color(STUDIO_DIM));
            self.audio_buffer_picker(ui, "audio_buffer_frames", &mut frames);
        });
        if let Some(driver) = &self.driver {
            let info = driver.info();
            let actual = info.requested_fixed_buffer_frames
                .map_or("set by the sound server".to_string(), |f| format!("{f} frames"));
            ui.label(egui::RichText::new(format!("{} · {} Hz · {actual}", info.backend, info.sample_rate))
                .size(10.0).color(STUDIO_DIM));
        }
        self.audio_route_controls(ui);
        self.set_buffer_frames(frames);
    }

    fn clear_device_recovery(&mut self) {
        self.audio_health.lost_device = None;
        self.audio_health.pinned_output = None;
        self.audio_health.jack_output_to_restore = None;
        self.audio_health.missing_jack_capture = None;
        self.audio_health.jack_capture_to_restore.clear();
        self.audio_health.jack_destination = None;
        self.audio_health.outputs.clear();
        self.audio_health.probed_at = None;
        self.audio_health.probe = None;
    }

    fn set_alsa_output(&mut self, id: Option<cpal::DeviceId>) {
        if self.audio_take_active() || self.settings.calibration_job.is_some() {
            return;
        }
        let value = id.as_ref().map(ToString::to_string).unwrap_or_default();
        if let Err(error) = self.settings.save("alsa-output", &value) {
            self.error = Some(format!("could not save the selected output: {error}"));
            return;
        }
        self.settings.alsa_output = id;
        self.hardware_outputs = HardwareOutputRouting::default();
        self.clear_device_recovery();
        self.error = None;
        self.input_probes.clear();
        self.drop_all_drivers();
        self.output_warm_attempted = false;
        self.restart_stream();
    }

    fn use_jack_default_connections(&mut self) {
        if self.backend != Backend::Jack || self.playing || self.audio_take_active() || self.settings.calibration_job.is_some()
        {
            return;
        }
        self.clear_device_recovery();
        self.error = None;
        self.input_probes.clear();
        self.drop_all_drivers();
        self.output_warm_attempted = false;
        self.status = "using jack default connections".into();
    }

    fn audio_route_controls(&mut self, ui: &mut egui::Ui) {
        if self.backend == Backend::Alsa {
            let selected = self.settings.alsa_output.as_ref();
            let label = selected.map_or_else(|| "auto (alsa default first)".into(), |id| {
                self.audio_health.outputs.iter().find(|choice| choice.id == *id)
                    .map_or_else(|| format!("{id} (unavailable)"), |choice| choice.label.clone())
            });
            let mut picked = None;
            let editable = !self.audio_take_active() && self.settings.calibration_job.is_none();
            ui.add_enabled_ui(editable, |ui| {
                egui::ComboBox::from_id_salt("alsa_output_route").selected_text(label).show_ui(ui, |ui| { eg_menu_body(ui);
                    if ui.selectable_label(selected.is_none(), "auto (alsa default first)").clicked() {
                        picked = Some(None);
                    }
                    for choice in &self.audio_health.outputs {
                        if choice.id.id() != "default"
                            && ui.selectable_label(selected == Some(&choice.id), format!("{} · {}", choice.label, choice.id.id())).clicked()
                        {
                            picked = Some(Some(choice.id.clone()));
                        }
                    }
                }).response.help("ALSA OUTPUT", "choose a remembered pcm identity or let rusty use the system default.");
            });
            if self.current_audio_driver().is_none() && self.audio_health.lost_device.is_none()
                && self.hardware_outputs.device.is_none() && self.audio_health.pinned_output.is_none()
                && let Some(id) = selected.and_then(matching_plughw)
                && self.audio_health.outputs.iter().any(|choice| choice.id == id)
            {
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled_ui(editable, |ui| {
                        eg_key(ui, "alsa-plug-retry", Vec2::new(120.0, 26.0), "USE PLUGHW", false, EgKeyStyle::Toggle)
                            .help("USE PLUGHW", "save this output and let ALSA convert the sample format on the same device. the card must be free.")
                            .clicked()
                    }).inner {
                        picked = Some(Some(id.clone()));
                    }
                    ui.label(id.to_string());
                });
            }
            if let Some(choice) = picked { self.set_alsa_output(choice); }
        }
        if self.backend == Backend::Jack
            && (self.audio_health.lost_device.is_some() || self.audio_health.jack_output_to_restore.is_some()
                || self.audio_health.missing_jack_capture.is_some() || !self.audio_health.jack_capture_to_restore.is_empty())
            && ui.add_enabled(!self.playing && !self.audio_take_active() && self.settings.calibration_job.is_none(), egui::Button::new("use jack default connections"))
                .help("JACK DEFAULT CONNECTIONS", "discard the saved connections and open the server's default ports.")
                .clicked()
        {
            self.use_jack_default_connections();
        }
        if let Some(driver) = self.driver.as_ref().or_else(|| self.parked_driver.as_ref().map(|driver| &driver.driver)) {
            let info = driver.info();
            let route = info.jack_route.as_ref().map(daw_engine::driver::JackRoute::peer_label);
            let actual = match route.as_deref() {
                Some("") => "awaiting manual jack connections",
                Some(peers) => peers,
                None if info.backend == "Jack" => "jack output unknown. check ports or restart audio.",
                None => &info.device_id,
            };
            // ALSA hardware and plug profiles can share a display name.
            let device = info.device.trim();
            let shown = if info.backend == "Jack" || device.is_empty() || info.backend == "Alsa" { actual } else { device };
            eg_value_row(ui, "output", shown).on_hover_text(format!(
                "{} · {} · {actual}", info.backend, info.device));
            if let Some(route) = &info.jack_route {
                let missing = route.unpatched_channels();
                if missing == 2 && info.channels == 2
                    && let Some(destination) = &self.audio_health.jack_destination
                {
                    let enabled = !self.playing && !self.audio_take_active() && self.settings.calibration_job.is_none();
                    let connect = ui.horizontal_wrapped(|ui| {
                        let clicked = ui.add_enabled_ui(enabled, |ui| {
                            eg_key(ui, "jack-connect", Vec2::new(108.0, 26.0), "CONNECT", false, EgKeyStyle::Toggle)
                                .help("CONNECT", "stop playback first. connect both unpatched JACK outputs to the front left and right ports.")
                                .clicked()
                        }).inner;
                        ui.colored_label(EG_AMBER, format!("{destination} · playback_FL / FR"));
                        clicked
                    }).inner;
                    if connect {
                        let result = route.connect_stereo(destination);
                        self.audio_health.probed_at = None;
                        match result {
                            Ok(()) => self.status = "jack stereo connection requested".into(),
                            Err(error) => self.error = Some(error),
                        }
                    }
                } else if missing > 0 {
                    ui.colored_label(EG_AMBER, "connect the missing JACK outputs to playback ports in your patchbay.");
                }
            }
        }
    }

    fn audio_buffer_picker(&self, ui: &mut egui::Ui, id: &str, frames: &mut u32) -> egui::Response {
        let rate = self.sample_rate;
        let jack = self.backend == Backend::Jack;
        let label = if jack { "server controlled".into() } else {
            format!("{frames} · {:.1} ms", buffer_latency_ms(*frames, rate))
        };
        ui.add_enabled_ui(!jack, |ui| {
            egui::ComboBox::from_id_salt(id).selected_text(label).show_ui(ui, |ui| { eg_menu_body(ui);
                for size in AUDIO_BUFFER_SIZES {
                    ui.selectable_value(frames, size,
                        format!("{size} frames · {:.1} ms", buffer_latency_ms(size, rate)));
                }
            }).response
        }).inner.help("BUFFER SIZE", "smaller buffers lower delay but need more cpu. jack and pipewire-jack use the server's period.")
    }

    /// Read the stream's health counters once per frame.
    fn poll_audio_health(&mut self, ctx: &egui::Context) {
        self.poll_device_probe(ctx);
        let Some(driver) = self.driver.as_ref().or_else(|| self.parked_driver.as_ref().map(|driver| &driver.driver)) else { return };
        let telemetry = Arc::clone(driver.telemetry());
        let info = driver.info();
        let health = &telemetry.health;
        let stream = Arc::as_ptr(&telemetry) as usize;
        if stream != self.audio_health.stream {
            self.audio_health.stream = stream;
            self.audio_health.logged_xruns = 0;
            self.audio_health.logged_gaps = 0;
            self.audio_health.logged_dropped = 0;
        }
        let dropped = dropped_commands(&telemetry);
        if dropped > self.audio_health.logged_dropped {
            eprintln!("[{}] audio command queue full: {} dropped, {dropped} total",
                unix_now(), dropped - self.audio_health.logged_dropped);
            self.status = format!("audio engine queue full: {dropped} commands dropped");
            self.audio_health.logged_dropped = dropped;
        }
        let xruns = health.backend_xruns.load(Ordering::Relaxed);
        if xruns > self.audio_health.logged_xruns {
            let frames = health.last_buffer_frames.load(Ordering::Relaxed);
            eprintln!("[{}] output backend xrun: {} new, {xruns} total, buffer {frames} frames at {} Hz",
                unix_now(), xruns - self.audio_health.logged_xruns, self.sample_rate);
            self.audio_health.logged_xruns = xruns;
        } else if xruns < self.audio_health.logged_xruns {
            self.audio_health.logged_xruns = xruns;
        }
        let gaps = health.timing_gaps.load(Ordering::Relaxed);
        if gaps > self.audio_health.logged_gaps {
            eprintln!("[{}] output callback timing gaps: {} new, {gaps} total", unix_now(), gaps - self.audio_health.logged_gaps);
        }
        self.audio_health.logged_gaps = gaps;
        if health.panicked.load(Ordering::Acquire) {
            eprintln!("audio engine stopped: a panic was caught in the render callback");
            self.stop_after_stream_failure();
            self.audio_health.engine_failed = true;
            self.error = Some("audio engine stopped: internal error. your project is safe; press restart audio.".into());
            self.status = "audio engine stopped".into();
        } else if health.device_lost.load(Ordering::Acquire) {
            eprintln!("Rusty playback output disconnected: {} ({})", info.device, info.device_id);
            let id: Option<cpal::DeviceId> = info.device_id.parse().ok();
            let backend = match id.as_ref().map(cpal::DeviceId::host) {
                Some(cpal::HostId::Jack) => Backend::Jack,
                Some(cpal::HostId::Alsa) => Backend::Alsa,
                Some(cpal::HostId::PulseAudio) => Backend::PulseAudio,
                _ => self.backend,
            };
            let lost = LostOutput { id, label: info.device.clone(), backend, jack_route: info.jack_route.clone() };
            let had_take = self.recorder.is_some() || self.session_performance.is_some();
            self.stop_after_stream_failure();
            let outcome = if had_take { self.error.take().unwrap_or_else(|| self.status.clone()) } else { String::new() };
            if backend == self.backend && backend != Backend::PulseAudio {
                self.audio_health.pinned_output = lost.id.clone();
            }
            self.audio_health.lost_device = Some(lost.clone());
            self.audio_health.probed_at = None; // probe right away
            self.error = Some(format!("playback output \"{}\" disconnected. playback stopped. {outcome}", lost.label));
            self.status = if lost.id.as_ref().is_some_and(|id| id.host() == cpal::HostId::Alsa && id.id() == "default") {
                "choose an alsa output in settings to resume".into()
            } else {
                "waiting for the playback output".into()
            };
            ctx.request_repaint_after(DEVICE_PROBE_INTERVAL);
        }
    }

    /// Stop everything after the stream died, keeping any take recorded
    /// so far.
    fn stop_after_stream_failure(&mut self) {
        if self.backend == Backend::Jack
            && let Some(route) = self.driver.as_ref().or_else(|| self.parked_driver.as_ref().map(|driver| &driver.driver))
            .and_then(|driver| driver.info().jack_route.clone())
        {
            self.audio_health.jack_output_to_restore = Some(route);
        }
        for (&track_id, probe) in &self.input_probes {
            if let Some(route) = probe.input.as_ref().ok().and_then(|input| input.stream.jack_route()) {
                self.audio_health.jack_capture_to_restore.insert(track_id, route.clone());
            }
        }
        if let Some(recording) = self.recorder.as_ref()
            && let Some(route) = recording.input_stream.as_ref().and_then(PinnedCaptureStream::jack_route)
        {
            if recording.clock.failed.load(Ordering::Acquire) {
                self.audio_health.missing_jack_capture = Some(route.clone());
            }
            self.audio_health.jack_capture_to_restore.insert(recording.track_id, route.clone());
        }
        self.drop_all_drivers();
        self.input_probes.clear();
        self.playing = false;
        if self.recorder.is_some() {
            self.finish_recording();
        }
        self.finish_midi_take();
    }

    /// RESTART AUDIO after a caught panic.
    fn restart_audio(&mut self) {
        if self.audio_take_active() {
            self.error = Some("finish the take before restarting audio".into());
            return;
        }
        if self.settings.calibration_job.is_some() {
            return;
        }
        self.audio_health.engine_failed = false;
        self.error = None;
        self.drop_all_drivers();
        self.output_warm_attempted = self.playing || self.any_audio_armed() || !self.midi_connections.is_empty();
        self.restart_for_edit();
        if self.error.is_none() {
            self.status = "audio restart requested".into();
        }
    }

    /// Start a probe when one is due and pick up finished ones.
    fn poll_device_probe(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.audio_health.probe {
            match rx.try_recv() {
                Ok(probe) => {
                    self.audio_health.probe = None;
                    self.apply_device_probe(probe);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(JACK_ROUTE_PROBE_INTERVAL);
                    return;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.audio_health.probe = None,
            }
        }
        // A parked stream alone does not need polling. While its routes are
        // visible, update them on the slower device-discovery interval.
        let monitoring = self.playing || self.recorder.is_some()
            || self.any_audio_armed() || !self.midi_connections.is_empty();
        let routes_visible = self.settings.open || self.show_devices;
        let (jack_output, jack_inputs) = if monitoring || routes_visible {
            let output = self.current_audio_driver().filter(|driver| driver.info().backend == "Jack")
                .map(|driver| (Arc::clone(driver.telemetry()), driver.info().jack_route.clone()));
            (output, self.jack_capture_routes())
        } else {
            (None, Vec::new())
        };
        let jack_active = jack_output.is_some() || !jack_inputs.is_empty();
        let list_outputs = self.backend == Backend::Alsa && routes_visible;
        let wanted = self.audio_health.lost_device.is_some() || self.audio_health.missing_jack_capture.is_some()
            || jack_active || list_outputs
            || (self.backend == Backend::PulseAudio && !self.playing && self.recorder.is_none());
        #[cfg(feature = "native-pipewire")]
        let wanted = wanted || self.settings.open;
        if !wanted || cfg!(test) {
            return;
        }
        let interval = if jack_active && monitoring { JACK_ROUTE_PROBE_INTERVAL } else { DEVICE_PROBE_INTERVAL };
        if self.audio_health.probed_at.is_some_and(|at| at.elapsed() < interval) {
            ctx.request_repaint_after(interval);
            return;
        }
        self.audio_health.probed_at = Some(Instant::now());
        let lost = self.audio_health.lost_device.clone();
        let missing_capture = self.audio_health.missing_jack_capture.clone();
        let read_rate = self.backend == Backend::PulseAudio;
        #[cfg(feature = "native-pipewire")]
        let pipewire = self.settings.open.then(|| self.pipewire.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new().name("rusty-device-probe".into()).spawn(move || {
            let graph = (jack_active || missing_capture.is_some() || lost.as_ref().is_some_and(|lost| lost.backend == Backend::Jack))
                .then(daw_engine::driver::JackGraph::open).flatten();
            let output_loss = graph.as_ref().and_then(|graph| {
                for (clock, route) in jack_inputs {
                    if !route.connected(graph) {
                        clock.failed.store(true, Ordering::Release);
                    }
                }
                jack_output.as_ref().and_then(|(telemetry, route)| {
                    (!route.as_ref()?.connected(graph)).then(|| Arc::clone(telemetry))
                })
            });
            let outputs = list_outputs.then(|| (Backend::Alsa, daw_engine::driver::output_devices(Backend::Alsa)));
            let returned_output = lost.and_then(|lost| {
                let id = lost.id?;
                let available = match lost.backend {
                    Backend::Jack => graph.as_ref().is_some_and(|graph| lost.jack_route.as_ref().is_none_or(|route| route.endpoints_present(graph))),
                    Backend::Alsa if id.id() == "default" => false,
                    _ => {
                        if let Some((backend, choices)) = &outputs && *backend == lost.backend {
                            choices.iter().any(|choice| choice.id == id)
                        } else {
                            daw_engine::driver::output_devices(lost.backend).iter().any(|choice| choice.id == id)
                        }
                    }
                };
                available.then_some(id)
            });
            let probe = DeviceProbe {
                jack_destination: graph.as_ref().and_then(|graph| graph.stereo_destination.clone()),
                jack_capture_channels: graph.as_ref().map(|graph| graph.system_ports(true).map_or(0, |ports| ports.len())),
                outputs,
                server_rate: read_rate.then(Studio::negotiate_sample_rate),
                #[cfg(feature = "native-pipewire")]
                pipewire_reachable: pipewire.map(|config| config.reachable()),
                returned_output,
                returned_capture: missing_capture.filter(|route| graph.as_ref().is_some_and(|graph| route.endpoints_present(graph))),
                pending_output: jack_output.and_then(|(telemetry, route)| match route {
                    None => Some((telemetry, graph?)),
                    Some(_) => None,
                }),
                output_loss,
            };
            let _ = tx.send(probe);
        });
        if spawned.is_ok() {
            self.audio_health.probe = Some(rx);
        }
        ctx.request_repaint_after(interval);
    }

    fn apply_device_probe(&mut self, probe: DeviceProbe) {
        #[cfg(feature = "native-pipewire")]
        if let Some(reachable) = probe.pipewire_reachable {
            self.audio_health.pipewire_reachable = reachable;
        }
        self.audio_health.jack_destination = probe.jack_destination;
        if self.backend == Backend::Jack && let Some(channels) = probe.jack_capture_channels {
            self.capture_devices = Some((Instant::now(), Ok(vec![jack_capture_source(channels)])));
        }
        if probe.server_rate.is_some() {
            self.audio_health.server_rate = probe.server_rate;
        }
        if let Some((backend, outputs)) = probe.outputs && backend == self.backend {
            self.audio_health.outputs = outputs;
        }
        // The stream may have been parked or replaced while the helper ran.
        if let Some((stream, graph)) = probe.pending_output
            && let Some(driver) = self.driver.as_mut().or_else(|| self.parked_driver.as_mut().map(|p| &mut p.driver))
            && Arc::ptr_eq(driver.telemetry(), &stream)
        {
            driver.retry_jack_route(&graph);
        }
        if let Some(telemetry) = probe.output_loss {
            telemetry.health.device_lost.store(true, Ordering::Release);
        }
        if let Some(returned) = probe.returned_capture
            && self.audio_health.missing_jack_capture.as_ref().is_some_and(|current| current.same_stream(&returned))
        {
            self.audio_health.missing_jack_capture = None;
            self.status = "jack capture ports are back. press record to start a new take.".into();
        }
        let Some(lost) = self.audio_health.lost_device.as_ref() else { return };
        if probe.returned_output.is_some() && probe.returned_output == lost.id {
            let label = lost.label.clone();
            self.audio_health.lost_device = None;
            self.status = format!("\"{label}\" is back. press play.");
            // Reopen the MIDI monitoring stream right away.
            if !self.midi_connections.is_empty() {
                self.start_monitor_driver();
            }
        }
    }

    /// Status-bar part: XRUN counter (click to reset) and the restart button.
    fn audio_health_footer(&mut self, ui: &mut egui::Ui) {
        if let Some(driver) = self.current_audio_driver()
            && let Some(reason) = driver.fallback_reason()
        {
            ui.colored_label(EG_AMBER, format!("{} → {}", backend_key(self.backend).to_uppercase(), driver.info().backend.to_uppercase()))
                .help("AUDIO FALLBACK", reason);
        }
        if let Some(driver) = self.current_audio_driver()
            && driver.info().backend == "Jack"
        {
            match &driver.info().jack_route {
                None => {
                    ui.colored_label(EG_AMBER, "JACK OUTPUT UNKNOWN · SETTINGS → AUDIO")
                        .help("JACK OUTPUT", "can't verify the output. check the ports or restart audio in Settings → Audio.");
                }
                Some(route) if route.unpatched_channels() > 0 => {
                    ui.colored_label(EG_AMBER, "JACK UNPATCHED · SETTINGS → AUDIO")
                        .help("JACK OUTPUT", "one or more outputs have no connection. check Settings → Audio or patch them manually.");
                }
                Some(_) => {}
            }
        }
        if self.audio_health.engine_failed {
            if ui.button(eg_legend("RESTART AUDIO"))
                .help("RESTART AUDIO", "the audio engine hit an internal error and went silent. this reopens the audio device; your project is unchanged.")
                .clicked()
            {
                self.restart_audio();
            }
            return;
        }
        let Some(driver) = &self.driver else { return };
        if driver.info().backend == "PipeWire" { return; }
        let telemetry = Arc::clone(driver.telemetry());
        let xruns = telemetry.health.backend_xruns.load(Ordering::Relaxed);
        let gaps = telemetry.health.timing_gaps.load(Ordering::Relaxed);
        let input_xruns = self.recorder.as_ref().map_or(0, |take| take.clock.xruns.load(Ordering::Relaxed));
        let color = if xruns == 0 { STUDIO_DIM } else { Color32::from_rgb(255, 149, 141) };
        if ui.add(egui::Label::new(egui::RichText::new(format!("XRUN {xruns} · GAPS {gaps}")).small().color(color))
            .sense(Sense::click()))
            .help("XRUNS", "xrun counts playback backend reports. gaps counts inferred missed callback periods. click to reset both.")
            .clicked()
        {
            telemetry.health.reset_xruns();
            self.audio_health.logged_xruns = 0;
        }
        if self.recorder.is_some() {
            ui.label(egui::RichText::new(format!("INPUT XRUN {input_xruns}")).small().color(STUDIO_DIM))
                .help("INPUT XRUNS", "capture backend reports for this take, where available.");
        }
        let disk = telemetry.stream_underruns.load(Ordering::Relaxed);
        if self.media_loader.streaming_enabled() {
            ui.label(egui::RichText::new(format!("DISK {disk}")).small()
                .color(if disk == 0 { STUDIO_DIM } else { EG_AMBER }))
                .help("DISK UNDERRUNS", "times a streamed clip ran out of read-ahead audio. the counter belongs to this project's media reader.");
        }
        let dropped = dropped_commands(&telemetry);
        if dropped > 0 {
            ui.add(egui::Label::new(egui::RichText::new(format!("DROPPED {dropped}")).small()
                .color(Color32::from_rgb(255, 149, 141))))
                .help("DROPPED", "commands the audio engine could not take because its queue was full, such as a flood of live midi or fader moves. arrangement notes and automation never use this queue. it should stay hidden; if it shows up, note what you were doing.");
        }
    }
}

/// Commands lost to a full UI→engine queue or a full scheduled-event store.
fn dropped_commands(telemetry: &daw_engine::EngineTelemetry) -> u64 {
    telemetry.queue_overflows.load(Ordering::Relaxed)
        + telemetry.pending_overflows.load(Ordering::Relaxed)
}

#[cfg(test)]
mod audio_health_tests {
    use super::*;

    #[test]
    fn h02_unknown_jack_output_is_not_advertised_as_playing() {
        assert_eq!(playback_route_status("Jack", None), "transport running");
        assert_eq!(playback_route_status("Alsa", None), "playing through Alsa");
    }

    #[test]
    fn alsa_conversion_preserves_the_named_card_and_pcm() {
        let id = |s: &str| cpal::DeviceId::new(cpal::HostId::Alsa, s);
        assert_eq!(matching_plughw(&id("hw:CARD=A6,DEV=1")), Some(id("plughw:CARD=A6,DEV=1")));
        for name in ["hw:CARD=2,DEV=1", "default", "plughw:CARD=A6,DEV=0", "hw:2,0"] {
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
            id: Some(id), label: "JACK Output".into(), backend: Backend::Jack, jack_route: None,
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

    #[test]
    fn a_device_that_comes_back_clears_the_lost_message() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.backend = Backend::Alsa;
        let id = cpal::DeviceId::new(cpal::HostId::Alsa, "hw:CARD=A6,DEV=0");
        studio.audio_health.lost_device = Some(LostOutput {
            id: Some(id.clone()), label: "AIR 192|6".into(), backend: Backend::Alsa, jack_route: None,
        });
        studio.audio_health.pinned_output = Some(id.clone());
        studio.error = Some("disconnected".into());
        let replacement = cpal::DeviceId::new(cpal::HostId::Alsa, "hw:CARD=Other,DEV=0");
        studio.apply_device_probe(DeviceProbe { returned_output: Some(replacement), server_rate: Some(44_100), ..DeviceProbe::default() });
        assert!(studio.audio_health.lost_device.is_some());
        assert_eq!(studio.audio_health.server_rate, Some(44_100));
        studio.apply_device_probe(DeviceProbe { returned_output: Some(id.clone()), ..DeviceProbe::default() });
        assert!(studio.audio_health.lost_device.is_none());
        assert!(studio.status.contains("is back"));
        assert_eq!(studio.driver_config().device_id, Some(id));
    }

    #[test]
    fn switching_back_to_a_previous_rate_reuses_its_decoded_media() {
        let mut studio = Studio::with_sample_rate(48_000);
        let path = PathBuf::from("/take.wav");
        let prepared = |rate: u32| PreparedAudio {
            asset: Arc::new(AudioAsset::Resident(Arc::new(daw_engine::media::ResidentAsset {
                id: daw_engine::media::AssetId {
                    content_digest: [0; 32],
                    sample_rate: std::num::NonZeroU32::new(rate).unwrap(),
                },
                frames: vec![StereoFrame::default(); (rate / 1000) as usize].into(),
            }))),
            peaks: Arc::from([]),
            peak_windows: RefCell::default(),
            resident_pcm: RefCell::default(),
        };
        studio.media.insert(path.clone(), prepared(48_000));
        studio.switch_sample_rate(44_100);
        assert!(studio.media.is_empty(), "44.1 kHz media is decoded fresh");
        studio.media.insert(path.clone(), prepared(44_100));
        studio.switch_sample_rate(48_000);
        assert_eq!(studio.media[&path].frames(), 48, "48 kHz media came back without decoding");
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
}
