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

/// What the background probe found.
#[derive(Debug, Default)]
struct DeviceProbe {
    /// (backend, device) for every output the backends list.
    outputs: Vec<(String, String)>,
    /// The sound server's rate (PulseAudio/PipeWire), when it could be read.
    server_rate: Option<u32>,
    #[cfg(feature = "native-pipewire")]
    pipewire_reachable: Option<bool>,
}

/// UI-side audio health state.
#[derive(Default)]
struct AudioHealthState {
    /// Xruns already logged for the current stream.
    logged_xruns: u64,
    /// Commands the engine's queues dropped, already reported.
    logged_dropped: u64,
    /// Telemetry identity, so a new stream restarts the log count.
    stream: usize,
    /// Set after a caught render panic until the user restarts audio.
    engine_failed: bool,
    /// The output that disappeared; cleared when it is back.
    lost_device: Option<String>,
    probe: Option<std::sync::mpsc::Receiver<DeviceProbe>>,
    probed_at: Option<Instant>,
    /// Latest server rate from the probe; Play uses it instead of `pactl`.
    server_rate: Option<u32>,
    #[cfg(feature = "native-pipewire")]
    pipewire_reachable: bool,
}

impl Studio {
    fn driver_config(&self) -> DriverConfig {
        DriverConfig {
            sample_rate: self.sample_rate,
            backend_preference: self.backend,
            buffer_frames: self.buffer_frames,
            #[cfg(feature = "native-pipewire")]
            pipewire: self.pipewire.clone(),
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
            Backend::PulseAudio | Backend::PipeWire => true,
            Backend::Jack => false,
            Backend::PulseAudio | Backend::Jack => true,
            _ => self.settings.preferred_sample_rate.is_some(),
        }
    }

    fn set_buffer_frames(&mut self, frames: u32) {
        #[cfg(feature = "native-pipewire")]
        let selecting_fixed = self.backend == Backend::PipeWire && !self.pipewire.fixed_quantum;
        #[cfg(not(feature = "native-pipewire"))]
        let selecting_fixed = false;
        if (frames == self.buffer_frames && !selecting_fixed) || !AUDIO_BUFFER_SIZES.contains(&frames) {
            return;
        }
        if self.recorder.is_some() {
            self.error = Some("Finish the take before changing the buffer size".into());
            return;
        }
        self.input_probes.clear();
        self.buffer_frames = frames;
        #[cfg(feature = "native-pipewire")]
        { self.pipewire.fixed_quantum = true; }
        if let Err(error) = save_buffer_frames(&audio_buffer_path(), frames) {
            self.error = Some(format!("Could not save the buffer size: {error}"));
        }
        // Only the stream restarts; the project and graph stay as they are.
        self.drop_all_drivers();
        self.restart_for_edit();
        self.status = format!("Buffer {frames} frames ({:.1} ms)",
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

    /// Audio-device controls in the devices panel.
    fn audio_output_controls(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("AUDIO OUTPUT").size(11.0).color(STUDIO_DIM));
        let mut frames = self.buffer_frames;
        let mut selected = false;
        let rate = self.sample_rate;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("BUFFER").size(10.0).color(STUDIO_DIM));
            egui::ComboBox::from_id_salt("audio_buffer_frames")
                .selected_text(format!("{frames} · {:.1} ms", buffer_latency_ms(frames, rate)))
                .show_ui(ui, |ui| {
                    for size in AUDIO_BUFFER_SIZES {
                        selected |= ui.selectable_value(&mut frames, size,
                            format!("{size} frames · {:.1} ms", buffer_latency_ms(size, rate))).clicked();
                    }
                })
                .response
                .help("BUFFER SIZE", "Smaller buffers lower the delay between playing and hearing, but need more CPU. If the XRUN counter climbs, pick a larger size. JACK and PipeWire-JACK use the server's size.");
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
        if selected { self.set_buffer_frames(frames); }
    }

    fn audio_buffer_picker(&self, ui: &mut egui::Ui, id: &str, frames: &mut u32) -> egui::Response {
        let rate = self.sample_rate;
        let jack = self.backend == Backend::Jack;
        let label = if jack { "Server controlled".into() } else {
            format!("{frames} · {:.1} ms", buffer_latency_ms(*frames, rate))
        };
        ui.add_enabled_ui(!jack, |ui| {
            egui::ComboBox::from_id_salt(id).selected_text(label).show_ui(ui, |ui| {
                for size in AUDIO_BUFFER_SIZES {
                    ui.selectable_value(frames, size,
                        format!("{size} frames · {:.1} ms", buffer_latency_ms(size, rate)));
                }
            }).response
        }).inner.help("BUFFER SIZE", "Smaller buffers lower delay but need more CPU. JACK and PipeWire-JACK use the server's period.")
    }

    /// Read the stream's health counters once per frame.
    fn poll_audio_health(&mut self, ctx: &egui::Context) {
        self.poll_device_probe(ctx);
        let Some(driver) = &self.driver else { return };
        let telemetry = Arc::clone(driver.telemetry());
        let device = driver.info().device.clone();
        let health = &telemetry.health;
        let stream = Arc::as_ptr(&telemetry) as usize;
        if stream != self.audio_health.stream {
            self.audio_health.stream = stream;
            self.audio_health.logged_xruns = 0;
            self.audio_health.logged_dropped = 0;
        }
        let dropped = dropped_commands(&telemetry);
        if dropped > self.audio_health.logged_dropped {
            eprintln!("[{}] audio command queue full: {} dropped, {dropped} total",
                unix_now(), dropped - self.audio_health.logged_dropped);
            self.status = format!("Audio engine queue full: {dropped} commands dropped");
            self.audio_health.logged_dropped = dropped;
        }
        let xruns = health.xruns.load(Ordering::Relaxed);
        if xruns > self.audio_health.logged_xruns {
            let frames = health.last_buffer_frames.load(Ordering::Relaxed);
            eprintln!("[{}] audio xrun: {} new, {xruns} total, buffer {frames} frames at {} Hz",
                unix_now(), xruns - self.audio_health.logged_xruns, self.sample_rate);
            self.audio_health.logged_xruns = xruns;
        } else if xruns < self.audio_health.logged_xruns {
            self.audio_health.logged_xruns = xruns;
        }
        if health.panicked.load(Ordering::Acquire) {
            eprintln!("audio engine stopped: a panic was caught in the render callback");
            self.stop_after_stream_failure();
            self.audio_health.engine_failed = true;
            self.error = Some("Audio engine stopped: internal error. Your project is safe; press RESTART AUDIO.".into());
            self.status = "Audio engine stopped".into();
        } else if health.device_lost.load(Ordering::Acquire) {
            self.stop_after_stream_failure();
            self.audio_health.lost_device = Some(device.clone());
            self.audio_health.probed_at = None; // probe right away
            self.error = Some(format!("Audio device \"{device}\" disconnected. Playback stopped{}. Plug it back in and Rusty reconnects.",
                if self.error.as_deref().is_some_and(|e| e.contains("take")) { "; the take so far is kept" } else { "" }));
            self.status = "Waiting for the audio device".into();
            ctx.request_repaint_after(DEVICE_PROBE_INTERVAL);
        }
    }

    /// Stop everything after the stream died, keeping any take recorded
    /// so far.
    fn stop_after_stream_failure(&mut self) {
        self.drop_all_drivers();
        self.playing = false;
        if self.recorder.is_some() {
            self.finish_recording();
        }
        self.finish_midi_take();
    }

    /// RESTART AUDIO after a caught panic.
    fn restart_audio(&mut self) {
        if self.recorder.is_some() {
            self.error = Some("Finish the take before restarting audio".into());
            return;
        }
        self.audio_health.engine_failed = false;
        self.error = None;
        self.drop_all_drivers();
        self.output_warm_attempted = self.playing || self.any_audio_armed() || self.midi_connection.is_some();
        self.restart_for_edit();
        self.status = "Audio restarted".into();
    }

    /// Start a probe when one is due and pick up finished ones.
    fn poll_device_probe(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.audio_health.probe {
            match rx.try_recv() {
                Ok(probe) => {
                    self.audio_health.probe = None;
                    self.apply_device_probe(probe);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.audio_health.probe = None,
            }
        }
        // Probe while a device is missing (to notice it coming back) and,
        // for PulseAudio, while stopped so Play has a fresh server rate.
        let wanted = self.audio_health.lost_device.is_some()
            || (self.backend == Backend::PulseAudio && !self.playing && self.recorder.is_none());
        #[cfg(feature = "native-pipewire")]
        let wanted = wanted || self.settings.open;
        if !wanted || cfg!(test) {
            return;
        }
        if self.audio_health.probed_at.is_some_and(|at| at.elapsed() < DEVICE_PROBE_INTERVAL) {
            ctx.request_repaint_after(DEVICE_PROBE_INTERVAL);
            return;
        }
        self.audio_health.probed_at = Some(Instant::now());
        let list_devices = self.audio_health.lost_device.is_some();
        let read_rate = self.backend == Backend::PulseAudio;
        #[cfg(feature = "native-pipewire")]
        let pipewire = self.settings.open.then(|| self.pipewire.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new().name("rusty-device-probe".into()).spawn(move || {
            let probe = DeviceProbe {
                outputs: if list_devices { daw_engine::driver::enumerate_device_names() } else { Vec::new() },
                server_rate: read_rate.then(Studio::negotiate_sample_rate),
                #[cfg(feature = "native-pipewire")]
                pipewire_reachable: pipewire.map(|config| config.reachable()),
            };
            let _ = tx.send(probe);
        });
        if spawned.is_ok() {
            self.audio_health.probe = Some(rx);
        }
        ctx.request_repaint_after(DEVICE_PROBE_INTERVAL);
    }

    fn apply_device_probe(&mut self, probe: DeviceProbe) {
        #[cfg(feature = "native-pipewire")]
        if let Some(reachable) = probe.pipewire_reachable {
            self.audio_health.pipewire_reachable = reachable;
        }
        if probe.server_rate.is_some() {
            self.audio_health.server_rate = probe.server_rate;
        }
        let Some(lost) = self.audio_health.lost_device.clone() else { return };
        if probe.outputs.iter().any(|(_, name)| *name == lost) {
            self.audio_health.lost_device = None;
            self.error = None;
            self.status = format!("\"{lost}\" is back. Press Play.");
            // Reopen the MIDI monitoring stream right away.
            if self.midi_connection.is_some() {
                self.start_monitor_driver();
            }
        }
    }

    /// Status-bar part: XRUN counter (click to reset) and the restart button.
    fn audio_health_footer(&mut self, ui: &mut egui::Ui) {
        if let Some(driver) = self.current_audio_driver()
            && let Some(reason) = driver.fallback_reason()
        {
            ui.small(format!("PIPEWIRE → {}", driver.info().backend.to_uppercase()))
                .help("AUDIO FALLBACK", reason);
        }
        if self.audio_health.engine_failed {
            if ui.button("RESTART AUDIO")
                .help("RESTART AUDIO", "The audio engine hit an internal error and went silent. This reopens the audio device; your project is unchanged.")
                .clicked()
            {
                self.restart_audio();
            }
            return;
        }
        let Some(driver) = &self.driver else { return };
        if driver.info().backend == "PipeWire" { return; }
        let telemetry = Arc::clone(driver.telemetry());
        let xruns = telemetry.health.xruns.load(Ordering::Relaxed);
        let color = if xruns == 0 { STUDIO_DIM } else { Color32::from_rgb(255, 149, 141) };
        if ui.add(egui::Label::new(egui::RichText::new(format!("XRUN {xruns}")).small().color(color))
            .sense(Sense::click()))
            .help("XRUNS", "Dropouts since the stream started: the device ran out of audio. Click to reset. If it keeps climbing, choose a larger buffer in Settings > AUDIO (Ctrl+,).")
            .clicked()
        {
            telemetry.health.reset_xruns();
            self.audio_health.logged_xruns = 0;
        }
        let disk = telemetry.stream_underruns.load(Ordering::Relaxed);
        if self.media_loader.streaming_enabled() {
            ui.label(egui::RichText::new(format!("DISK {disk}")).small()
                .color(if disk == 0 { STUDIO_DIM } else { EG_AMBER }))
                .help("DISK UNDERRUNS", "Times a streamed clip ran out of read-ahead audio. The counter belongs to this project's media reader.");
        }
        let dropped = dropped_commands(&telemetry);
        if dropped > 0 {
            ui.add(egui::Label::new(egui::RichText::new(format!("DROPPED {dropped}")).small()
                .color(Color32::from_rgb(255, 149, 141))))
                .help("DROPPED", "Commands the audio engine could not take because its queue was full, such as a flood of live MIDI or fader moves. Arrangement notes and automation never use this queue. It should stay hidden; if it shows up, note what you were doing.");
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
        studio.audio_health.lost_device = Some("AIR 192|6".into());
        studio.error = Some("disconnected".into());
        studio.apply_device_probe(DeviceProbe {
            outputs: vec![("Alsa".into(), "Other".into())],
            server_rate: Some(44_100),
            #[cfg(feature = "native-pipewire")]
            pipewire_reachable: None,
        });
        assert!(studio.audio_health.lost_device.is_some());
        assert_eq!(studio.audio_health.server_rate, Some(44_100));
        studio.apply_device_probe(DeviceProbe { outputs: vec![("Alsa".into(), "AIR 192|6".into())], ..DeviceProbe::default() });
        assert!(studio.audio_health.lost_device.is_none());
        assert!(studio.error.is_none());
        assert!(studio.status.contains("is back"));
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
