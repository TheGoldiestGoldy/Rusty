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

/// The first line of an ALSA device description: "card, device".
fn output_first_line(label: &str) -> &str {
    label.lines().next().unwrap_or(label).trim()
}

/// The default sound-server sink's description, from `pactl info` and
/// `pactl list sinks`. Pure, so the label can be tested without a server.
fn default_sink_description(info: &str, sinks: &str) -> Option<String> {
    let default_name = info.lines().find_map(|line| line.trim().strip_prefix("Default Sink: "))?.trim();
    let mut name = None;
    for line in sinks.lines() {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("Name: ") {
            name = Some(value.trim());
        } else if let Some(value) = line.strip_prefix("Description: ")
            && name == Some(default_name)
        {
            return Some(value.trim().to_owned());
        }
    }
    None
}

/// Ask the sound server which sink is default. Runs on the probe thread
/// only, bounded like the sample-rate probe.
fn sound_server_default() -> Option<String> {
    let limit = Duration::from_secs(2);
    let info = command_output_within(Command::new("pactl").arg("info"), limit)?;
    let sinks = command_output_within(Command::new("pactl").args(["list", "sinks"]), limit)?;
    if !info.status.success() || !sinks.status.success() {
        return None;
    }
    default_sink_description(&String::from_utf8_lossy(&info.stdout), &String::from_utf8_lossy(&sinks.stdout))
}

/// True for PulseAudio itself. PipeWire's emulation reports
/// `PulseAudio (on PipeWire x.y.z)`.
fn is_real_pulseaudio(info: &str) -> bool {
    info.lines().any(|line| line.trim() == "Server Name: pulseaudio")
}

fn pulseaudio_holds_the_cards() -> bool {
    command_output_within(Command::new("pactl").env("LC_ALL", "C").arg("info"), Duration::from_secs(2))
        .is_some_and(|info| is_real_pulseaudio(&String::from_utf8_lossy(&info.stdout)))
}

const JACK_WITHOUT_CARDS: &str = "PulseAudio is holding the sound cards, so JACK has nowhere to play. choose the PulseAudio driver, or replace PulseAudio with pipewire-pulse.";

/// The named ALSA card an exact PCM identity belongs to, from `CARD=<name>`.
/// Virtual PCMs such as `default` have no card.
fn alsa_card(id: &cpal::DeviceId) -> Option<&str> {
    if id.host() != cpal::HostId::Alsa {
        return None;
    }
    let (_, address) = id.id().split_once(':')?;
    let card = address.split(',').next()?.trim().strip_prefix("CARD=")?;
    (!card.is_empty()).then_some(card)
}

/// A recognizable hardware family for the short list. This only decides
/// presentation order: every identity stays reachable under all outputs.
fn recognizable_output(label: &str) -> Option<&'static str> {
    let lower = label.to_lowercase();
    if lower.contains("air 192") || lower.contains("air192") {
        Some("AIR 192|6")
    } else if (lower.contains("hda intel") || lower.contains("built-in") || lower.contains("sof-hda"))
        && !lower.contains("hdmi")
        && !lower.contains("digital")
        && !lower.contains("iec958")
    {
        Some("built-in audio")
    } else {
        None
    }
}

/// The short-list name: the family tag plus the device part of the
/// description, e.g. "AIR 192|6 · USB Audio".
fn output_short_label(tag: &str, label: &str) -> String {
    let detail = output_first_line(label).split_once(',').map_or("", |(_, device)| device.trim());
    if detail.is_empty() {
        tag.to_owned()
    } else {
        format!("{tag} · {detail}")
    }
}

/// The ALSA device index in an exact PCM identity, for a stable choice.
fn device_index(id: &cpal::DeviceId) -> u32 {
    id.id().split(',').find_map(|part| part.trim().strip_prefix("DEV=")).and_then(|index| index.parse().ok()).unwrap_or(0)
}

/// The representative PCM of one card: an analog raw hardware identity
/// first, then its plug/alias forms. The other aliases are not equivalent
/// and remain listed under all outputs. A card that only enumerates a
/// headphone endpoint is not promoted: nothing proves it is the main output.
fn primary_output<'a>(choices: &'a [daw_engine::driver::DeviceChoice], card: &str) -> Option<&'a daw_engine::driver::DeviceChoice> {
    let of_card = || choices.iter().filter(|choice| alsa_card(&choice.id) == Some(card));
    let usable = || of_card().filter(|choice| !choice.label.to_lowercase().contains("headphone"));
    let analog = || usable().filter(|choice| {
        let lower = choice.label.to_lowercase();
        !lower.contains("hdmi") && !lower.contains("digital") && !lower.contains("iec958") && !lower.contains("s/pdif")
    });
    let pick = |choices: &mut dyn Iterator<Item = &'a daw_engine::driver::DeviceChoice>, prefix: &str| {
        choices.filter(|choice| choice.id.id().starts_with(prefix)).min_by_key(|choice| device_index(&choice.id))
    };
    pick(&mut analog(), "hw:")
        .or_else(|| pick(&mut analog(), "plughw:"))
        .or_else(|| pick(&mut analog(), "front:"))
        .or_else(|| analog().min_by_key(|choice| device_index(&choice.id)))
        .or_else(|| pick(&mut usable(), "hw:"))
        .or_else(|| usable().next())
}

/// One selectable ALSA output. `unavailable` marks a saved identity that is
/// no longer enumerated; it is still shown and can never be rewritten silently.
#[derive(Clone, Debug, PartialEq, Eq)]
struct OutputEntry {
    id: cpal::DeviceId,
    label: String,
    unavailable: bool,
}

impl OutputEntry {
    fn shown(&self, exact: bool) -> String {
        let suffix = if self.unavailable { " (unavailable)" } else { "" };
        if exact {
            format!("{} · {}{suffix}", self.label, self.id.id())
        } else {
            format!("{}{suffix}", self.label)
        }
    }
}

/// The grouped ALSA output menu. Built only from the background probe's
/// cached list: nothing is enumerated or opened while painting.
#[derive(Default)]
struct OutputMenu {
    auto_label: String,
    auto_help: String,
    pinned: Option<OutputEntry>,
    primary: Vec<OutputEntry>,
    all: Vec<OutputEntry>,
}

impl OutputMenu {
    fn entry(&self, id: &cpal::DeviceId) -> Option<&OutputEntry> {
        self.pinned.iter().chain(&self.primary).chain(&self.all).find(|entry| entry.id == *id)
    }

    /// Every distinct identity in menu order, for tests and hit checks.
    #[cfg(test)]
    fn identities(&self) -> Vec<&cpal::DeviceId> {
        self.pinned.iter().chain(&self.primary).chain(&self.all).map(|entry| &entry.id).collect()
    }
}

/// Group the enumerated outputs into the short list and all outputs. The
/// saved pin keeps its exact identity even when the device is gone.
fn build_output_menu(
    choices: &[daw_engine::driver::DeviceChoice],
    pinned: Option<&cpal::DeviceId>,
    lost_label: Option<&str>,
    server_default: Option<&str>,
) -> OutputMenu {
    let default = choices.iter().find(|choice| choice.id.id() == "default");
    let (auto_label, auto_help) = match default {
        Some(choice) => {
            let pcm = output_first_line(&choice.label);
            // ALSA's default is a plugin. Only when it is the sound server can
            // its actual destination be named from the server's own default sink.
            match server_default.filter(|_| pcm.to_lowercase().contains("pulseaudio")) {
                Some(sink) => (format!("auto · {sink}"), format!("follows the system default: {pcm} → {sink}")),
                None => (format!("auto · {pcm}"), format!("follows the system default: {pcm}")),
            }
        }
        None => ("auto · system default".into(), "follows the system default output.".into()),
    };
    let mut menu = OutputMenu { auto_label, auto_help, ..OutputMenu::default() };
    let mut cards: Vec<(&'static str, &str)> = Vec::new();
    for choice in choices {
        let (Some(card), Some(tag)) = (alsa_card(&choice.id), recognizable_output(&choice.label)) else { continue };
        if cards.iter().any(|(known, _)| *known == tag) {
            continue;
        }
        cards.push((tag, card));
    }
    cards.sort_by_key(|(tag, _)| usize::from(*tag != "AIR 192|6"));
    for (tag, card) in cards {
        if let Some(choice) = primary_output(choices, card) {
            menu.primary.push(OutputEntry {
                id: choice.id.clone(),
                label: output_short_label(tag, &choice.label),
                unavailable: false,
            });
        }
    }
    if let Some(id) = pinned
        && !menu.primary.iter().any(|entry| entry.id == *id)
    {
        let known = choices.iter().any(|choice| choice.id == *id);
        let label = choices.iter().find(|choice| choice.id == *id)
            .map(|choice| format!("saved output · {}", output_first_line(&choice.label)))
            .or_else(|| lost_label.map(|label| format!("saved output · {label}")))
            .unwrap_or_else(|| format!("saved output · {}", id.id()));
        menu.pinned = Some(OutputEntry { id: id.clone(), label, unavailable: !known });
    }
    for choice in choices {
        if choice.id.id() == "default"
            || pinned == Some(&choice.id)
            || menu.primary.iter().any(|entry| entry.id == choice.id)
        {
            continue;
        }
        menu.all.push(OutputEntry {
            id: choice.id.clone(),
            label: output_first_line(&choice.label).to_owned(),
            unavailable: false,
        });
    }
    menu
}

/// Draw one group of output entries. `exact` rows keep the full PCM identity
/// visible so identical display names stay distinguishable.
fn output_menu_entries<'a>(
    ui: &mut egui::Ui,
    picked: &mut Option<Option<cpal::DeviceId>>,
    entries: impl IntoIterator<Item = &'a OutputEntry>,
    selected: Option<&cpal::DeviceId>,
    exact: bool,
) {
    for entry in entries {
        let response = ui.selectable_label(selected == Some(&entry.id), entry.shown(exact))
            .on_hover_text(format!("{} · {}", entry.label, entry.id));
        if response.clicked() {
            *picked = Some(Some(entry.id.clone()));
            ui.close();
        }
    }
}

/// True when a saved ALSA output exists and the opened stream is not it
/// (or no stream is open). Auto never counts as a saved choice.
fn saved_output_differs(saved: Option<&cpal::DeviceId>, actual: Option<&str>) -> bool {
    let Some(id) = saved else { return false };
    actual.map(str::to_owned) != Some(id.to_string())
}

/// Plain channel names for an opened output. Every playback route is a
/// stereo pair, so two channels are always 1+2.
fn output_channel_layout(channels: u16) -> String {
    match channels {
        0 => "no channels".into(),
        1 => "mono · channel 1".into(),
        2 => "stereo · channels 1+2".into(),
        count => format!("{count} channels · 1–{count}"),
    }
}

/// The buffer facts kept apart: the saved setting, what Rusty asked the
/// backend for, what the backend accepted (or manages itself) and what the
/// callbacks actually deliver.
fn buffer_report(
    info: &daw_engine::DriverInfo,
    configured: Option<u32>,
    observed: Option<(u32, u32)>,
    stalled: bool,
) -> String {
    use daw_engine::driver::BufferSelection;
    let requested = info.requested_fixed_buffer_frames;
    let negotiated = info.negotiated_buffer_frames;
    let mut parts = Vec::new();
    match info.buffer_selection {
        BufferSelection::Unsupported { requested: wanted, min, max } => {
            let mut text = match configured {
                Some(configured) if configured != wanted => format!(
                    "set {configured}, asked {wanted}: neither offered ({min}-{max})"
                ),
                _ => format!("set {wanted} not offered ({min}-{max})"),
            };
            // The backend opens at its own default; name that period so the
            // callback size cannot be mistaken for it.
            match negotiated {
                Some(negotiated) => text.push_str(&format!(", backend default {negotiated}")),
                None => text.push_str(", using the backend default"),
            }
            parts.push(text);
        }
        BufferSelection::Unknown => parts.push(match negotiated {
            Some(negotiated) => format!("period unknown, backend reports {negotiated}"),
            None => "period unknown".to_owned(),
        }),
        BufferSelection::ServerManaged => parts.push(match negotiated {
            Some(negotiated) => format!("server-managed, backend {negotiated}"),
            None => "server-managed".to_owned(),
        }),
        BufferSelection::Fixed => {
            let requested = requested.unwrap_or_default();
            match (configured, negotiated) {
                (Some(configured), Some(negotiated))
                    if configured == requested && negotiated == requested =>
                {
                    parts.push(format!("{requested} frames"));
                }
                _ => {
                    parts.push(match configured {
                        Some(configured) if configured != requested => {
                            format!("set {configured}, asked {requested}")
                        }
                        _ => format!("asked {requested}"),
                    });
                    parts.push(match negotiated {
                        Some(negotiated) => format!("backend {negotiated}"),
                        None => "backend period unknown".to_owned(),
                    });
                }
            }
        }
    }
    let suffix = if stalled { " (stalled)" } else { "" };
    parts.push(match observed {
        Some((min, max)) if min == max => format!("callback {min}{suffix}"),
        Some((min, max)) => format!("callback {min}-{max}{suffix}"),
        None => "callback pending".to_owned(),
    });
    parts.join(" · ")
}

/// Whether the callback counter has stopped advancing. Returns the verdict
/// and the state to compare next frame.
fn callback_progress(
    previous: Option<(u64, Instant)>,
    callbacks: u64,
    now: Instant,
    timeout: Duration,
) -> (bool, (u64, Instant)) {
    match previous {
        Some((last, at)) if callbacks == last => (now.duration_since(at) > timeout, (last, at)),
        _ => (false, (callbacks, now)),
    }
}

/// The callback frame range this stream has delivered, if any.
fn observed_callback_range(health: &daw_engine::health::StreamHealth) -> Option<(u32, u32)> {
    let min = health.callback_frames_min.load(Ordering::Relaxed);
    let max = health.callback_frames_max.load(Ordering::Relaxed);
    (min > 0 && max >= min).then_some((min, max))
}


/// What the background probe found.
#[derive(Default)]
struct DeviceProbe {
    jack_destination: Option<String>,
    jack_without_cards: bool,
    jack_capture_channels: Option<usize>,
    outputs: Option<(Backend, Vec<daw_engine::driver::DeviceChoice>)>,
    /// The sound server's rate (PulseAudio/PipeWire), when it could be read.
    server_rate: Option<u32>,
    /// The sound server's default sink description, when it could be read.
    server_default: Option<String>,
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
    /// What the user still has to read about a lost device. Display only.
    loss: Option<LossNotice>,
    jack_destination: Option<String>,
    /// The JACK graph has no playback ports because PulseAudio holds the cards.
    jack_without_cards: bool,
    /// Xruns already logged for the current stream.
    logged_xruns: u64,
    logged_gaps: u64,
    /// Commands the engine's queues dropped, already reported.
    logged_dropped: u64,
    /// Telemetry identity, so a new stream restarts the log count.
    stream: usize,
    /// Callback progress watch: stream identity, last count and when it last changed.
    callback_watch: Option<(usize, u64, Instant)>,
    /// The open stream has stopped delivering callbacks.
    stream_stalled: bool,
    /// The stall was already reported for this stream.
    logged_stall: bool,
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
    /// Latest default sink description, so Auto can name the real device.
    server_default: Option<String>,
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

    /// The rate the next stream will actually open at, including an AUTO
    /// server-rate probe that has not been applied to `sample_rate` yet.
    fn effective_output_sample_rate(&mut self) -> u32 {
        if self.follows_stream_rate() {
            self.play_sample_rate()
        } else {
            self.sample_rate
        }
    }

    /// Central output-clock invalidation for device, route and configuration
    /// replacements. Queued intent bound to the old clock is canceled before
    /// any driver is retired.
    fn note_output_clock_reconfiguration(&mut self, reason: &str) -> bool {
        self.audio_reconfig_generation = self.audio_reconfig_generation.wrapping_add(1);
        self.clear_publication_failure();
        self.cancel_queued_recording_for_audio_reconfiguration(reason)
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
        self.note_output_clock_reconfiguration("the audio buffer changed.");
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
        self.note_output_clock_reconfiguration("the audio sample rate changed.");
        self.prepared_live_media_override = None;
        let old = std::mem::replace(&mut self.sample_rate, rate);
        let current = std::mem::take(&mut self.media);
        self.media = match self.media_other_rate.take() {
            Some((cached, media)) if cached == rate => media,
            _ => HashMap::new(),
        };
        self.media_other_rate = Some((old, current));
        // The click may still be waiting for the double-click deadline.
        if let Some(seek) = &mut self.pending_empty_lane_seek {
            let map = &self.project.tempo_map;
            seek.frame = RestartOrigin::new(seek.frame, old, map).resolve(map, rate);
        }
        // A restart that is still waiting for admission or a worker carries
        // the only trustworthy position across this rate change. Convert it
        // exactly once and rebind it to the new clock.
        if let Some(origin) = self.pending_restart_origin.take() {
            // A rate-only change keeps the origin's coordinate system and
            // scales elapsed time; converting through another tempo map here
            // would move the position even when only the clock changed.
            let map = origin.tempo_map.clone();
            let frame = origin.resolve(&map, rate);
            self.playhead_frame = frame;
            self.pending_restart_origin = Some(RestartOrigin::new(frame, rate, &map));
        } else if self.playing
            && self.playback_view == View::Arrangement
            && self.publication_rebuild_job.as_ref().is_some_and(|job| {
                matches!(job.purpose, PublicationRebuildPurpose::LiveRefresh)
                    && job.tempo_map_is_playback
                    && job.expected_playback_instance == Some(self.playback_instance)
            })
        {
            // A live refresh does not own the transport. Convert the latest
            // cursor at the clock boundary, even when it advanced without a seek.
            let map = self.playback_tempo_map();
            self.playhead_frame = RestartOrigin::new(self.playhead_frame, old, map)
                .resolve(map, rate);
        }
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
        let publication_error = if had_session_take {
            self.error = None;
            self.drop_all_drivers();
            self.error.take()
        } else {
            None
        };
        let rate = negotiate_rate(self);
        if rate == self.sample_rate {
            if had_session_take {
                self.error = publication_error;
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
        if let Some(driver) = self.current_audio_driver() {
            let info = driver.info();
            let report = buffer_report(
                info,
                Some(self.buffer_frames),
                observed_callback_range(&driver.telemetry().health),
                self.audio_health.stream_stalled,
            );
            ui.label(egui::RichText::new(format!("{} · {} Hz · {report}", info.backend, info.sample_rate))
                .size(10.0).color(STUDIO_DIM))
                .on_hover_text("the saved setting, what was asked of the backend, what it accepted and the callback sizes actually measured.");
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
        self.audio_health.jack_without_cards = false;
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
        self.note_output_clock_reconfiguration("the ALSA output device changed.");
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
        self.status = "using jack default connections".into();
        self.note_output_clock_reconfiguration("the JACK output connections changed.");
        self.input_probes.clear();
        self.drop_all_drivers();
        self.output_warm_attempted = false;
    }

    /// Apply the result of an explicit JACK stereo CONNECT. A successful
    /// connection changes the output route and invalidates queued intent.
    fn apply_jack_connect_result(&mut self, result: Result<(), String>) -> bool {
        self.audio_health.probed_at = None;
        match result {
            Ok(()) => {
                let canceled = self.note_output_clock_reconfiguration(
                    "the JACK output connections changed.",
                );
                if !canceled {
                    self.status = "jack stereo connection requested".into();
                }
                true
            }
            Err(error) => {
                self.error = Some(error);
                false
            }
        }
    }

    /// The saved pin's display label, from the probe list or the loss record.
    fn pinned_output_label(&self) -> Option<String> {
        let id = self.settings.alsa_output.as_ref()?;
        self.audio_health.outputs.iter().find(|choice| choice.id == *id)
            .map(|choice| output_first_line(&choice.label).to_owned())
            .or_else(|| self.audio_health.lost_device.as_ref()
                .filter(|lost| lost.id.as_ref() == Some(id))
                .map(|lost| lost.label.clone()))
    }

    fn audio_route_controls(&mut self, ui: &mut egui::Ui) {
        if self.backend == Backend::Alsa {
            let menu = build_output_menu(
                &self.audio_health.outputs,
                self.settings.alsa_output.as_ref(),
                self.pinned_output_label().as_deref(),
                self.audio_health.server_default.as_deref(),
            );
            let selected = self.settings.alsa_output.clone();
            let current = selected.as_ref().map_or_else(|| menu.auto_label.clone(), |id| {
                menu.entry(id).map_or_else(|| {
                    let suffix = if menu.pinned.as_ref().is_some_and(|entry| entry.unavailable) { " (unavailable)" } else { "" };
                    format!("{}{suffix}", id.id())
                }, |entry| entry.shown(false))
            });
            let mut picked = None;
            let editable = !self.audio_take_active() && self.settings.calibration_job.is_none();
            let combo = ui.add_enabled_ui(editable, |ui| {
                egui::ComboBox::from_id_salt("alsa_output_route")
                    .width(ui.available_width().min(340.0))
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        eg_menu_body(ui);
                        if ui.selectable_label(selected.is_none(), &menu.auto_label)
                            .on_hover_text(&menu.auto_help)
                            .clicked()
                        {
                            picked = Some(None);
                            ui.close();
                        }
                        output_menu_entries(ui, &mut picked, menu.pinned.iter(), selected.as_ref(), true);
                        if !menu.primary.is_empty() {
                            ui.separator();
                        }
                        output_menu_entries(ui, &mut picked, menu.primary.iter(), selected.as_ref(), false);
                        if !menu.all.is_empty() {
                            // A labelled section, not a collapsing header: a click
                            // inside a combo popup closes it, so a header could not
                            // stay open for a second choice.
                            ui.separator();
                            ui.label(eg_menu_title(&format!("all outputs · {}", menu.all.len())))
                                .on_hover_text("every enumerated pcm identity, including aliases and virtual devices, with its exact id.");
                            output_menu_entries(ui, &mut picked, menu.all.iter(), selected.as_ref(), true);
                        }
                    }).response
                    .help("ALSA OUTPUT", "auto follows the system default. the short list names recognizable hardware; all outputs keeps every exact pcm identity, including aliases and virtual devices.")
            });
            self.settings_anchor(ui, "output", combo.inner.rect);
            if self.current_audio_driver().is_none() && self.audio_health.lost_device.is_none()
                && self.hardware_outputs.device.is_none() && self.audio_health.pinned_output.is_none()
                && let Some(id) = selected.as_ref().and_then(matching_plughw)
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
        // The saved choice and the opened route are separate facts: show the
        // saved one when the stream runs somewhere else (or nowhere).
        if self.backend == Backend::Alsa
            && let Some(id) = self.settings.alsa_output.clone()
        {
            let pin = id.to_string();
            let actual = self.current_audio_driver().map(|driver| driver.info().device_id.clone());
            if saved_output_differs(Some(&id), actual.as_deref()) {
                let label = self.pinned_output_label().unwrap_or_else(|| id.id().to_string());
                eg_value_row(ui, "selected", &format!("{} · {}", id.id(), label))
                    .on_hover_text(format!("{pin} · the saved output is kept even while it is unavailable."));
            }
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
            // ALSA hardware and plug profiles can share a display name, so
            // the exact identity leads there; channels are named separately
            // from the device.
            let device = info.device.trim();
            let shown = if info.backend == "Jack" {
                actual.to_owned()
            } else if info.backend == "Alsa" {
                let identity = if info.device_id.is_empty() { device } else { &info.device_id };
                format!("{identity} · {}", output_channel_layout(info.channels))
            } else {
                device.to_owned()
            };
            eg_value_row(ui, "output", &shown).on_hover_text(format!(
                "{} · {} · {} · {}", info.backend, info.device, info.device_id, output_channel_layout(info.channels)));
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
                        self.apply_jack_connect_result(result);
                    }
                } else if missing > 0 {
                    ui.colored_label(EG_AMBER, if self.audio_health.jack_without_cards {
                        JACK_WITHOUT_CARDS
                    } else {
                        "connect the missing JACK outputs to playback ports in your patchbay."
                    });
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
            self.audio_health.callback_watch = None;
            self.audio_health.stream_stalled = false;
            self.audio_health.logged_stall = false;
        }
        // A stream is only healthy while its callback counter advances. The
        // first callback alone can be followed by silence.
        let callbacks = telemetry.callbacks.load(Ordering::Relaxed);
        let previous = self.audio_health.callback_watch
            .filter(|(watched, _, _)| *watched == stream)
            .map(|(_, count, at)| (count, at));
        let (stalled, (count, at)) = callback_progress(previous, callbacks, Instant::now(), Duration::from_secs(2));
        self.audio_health.callback_watch = Some((stream, count, at));
        self.audio_health.stream_stalled = stalled;
        if stalled
            && !self.audio_health.logged_stall
            && !health.panicked.load(Ordering::Acquire)
            && !health.device_lost.load(Ordering::Acquire)
        {
            self.audio_health.logged_stall = true;
            eprintln!("[{}] audio output stalled: no callback for over 2 s", unix_now());
            self.error = Some("audio output stopped delivering callbacks. your project is safe; press restart audio.".into());
            self.status = "audio output stalled".into();
            self.audio_health.engine_failed = true;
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
            eprintln!("[{}] output backend xrun: {} new, {xruns} total, last callback {frames} frames at {} Hz",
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
            self.note_output_loss(lost.label.clone(), had_take);
            self.stop_after_stream_failure();
            let outcome = if had_take { self.interrupted_take_outcome().unwrap_or_default() } else { String::new() };
            if backend == self.backend && backend != Backend::PulseAudio {
                self.audio_health.pinned_output = lost.id.clone();
            }
            self.audio_health.lost_device = Some(lost.clone());
            self.audio_health.probed_at = None; // probe right away
            self.error = Some(format!("playback output \"{}\" disconnected. playback stopped. {outcome}", lost.label).trim_end().to_owned());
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
        let active_jack_route = self
            .recorder
            .as_ref()
            .and_then(|recording| {
                recording
                    .input_stream
                    .as_ref()
                    .and_then(PinnedCaptureStream::jack_route)
            });
        if let Some(route) = active_jack_route {
            if self.recorder.as_ref().is_some_and(|recording| {
                recording.clock.failed.load(Ordering::Acquire)
                    || recording.clock.fault_kind() == Some(CaptureFaultKind::DeviceFailure)
            }) {
                self.audio_health.missing_jack_capture = Some(route.clone());
            }
            let lane_tracks = self.recording_lane_track_ids();
            for track_id in lane_tracks {
                self.audio_health
                    .jack_capture_to_restore
                    .insert(track_id, route.clone());
            }
        }
        self.drop_all_drivers();
        self.input_probes.clear();
        // A device that comes back never brings a live return with it.
        self.clear_input_monitors();
        self.playing = false;
        self.playback_instance = self.playback_instance.wrapping_add(1);
        self.publication_refresh_pending = None;
        self.publication_rebuild_needed = false;
        if matches!(
            self.deferred_publication_refresh,
            Some(DeferredPublicationRefresh::FullRestart)
        ) {
            self.deferred_publication_refresh = None;
        }
        self.clear_publication_failure();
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
        self.note_output_clock_reconfiguration("audio was restarted.");
        self.audio_health.engine_failed = false;
        self.error = None;
        self.clear_publication_failure();
        self.drop_all_drivers();
        self.output_warm_attempted = self.playing || self.any_audio_input_wanted() || !self.midi_connections.is_empty();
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
            || self.any_audio_input_wanted() || !self.midi_connections.is_empty();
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
                        clock.note_device_failure();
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
                jack_without_cards: graph.as_ref().is_some_and(|graph| !graph.has_playback_ports())
                    && pulseaudio_holds_the_cards(),
                jack_capture_channels: graph.as_ref().map(|graph| graph.system_ports(true).map_or(0, |ports| ports.len())),
                outputs,
                server_rate: read_rate.then(Studio::negotiate_sample_rate),
                server_default: list_outputs.then(sound_server_default).flatten(),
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
        self.audio_health.jack_without_cards = probe.jack_without_cards;
        if self.backend == Backend::Jack && let Some(channels) = probe.jack_capture_channels {
            self.capture_devices = Some((Instant::now(), Ok(vec![jack_capture_source(channels)])));
        }
        if probe.server_rate.is_some() {
            self.audio_health.server_rate = probe.server_rate;
            if let Some(intent_rate) = self
                .pending_queued_resume
                .as_ref()
                .map(|intent| intent.sample_rate)
            {
                let effective = if self.follows_stream_rate() {
                    self.play_sample_rate()
                } else {
                    self.sample_rate
                };
                if effective != intent_rate {
                    self.cancel_queued_recording_for_audio_reconfiguration(
                        "the sound server sample rate changed.",
                    );
                }
            }
        }
        if probe.server_default.is_some() {
            self.audio_health.server_default = probe.server_default;
        }
        if let Some((backend, outputs)) = probe.outputs && backend == self.backend {
            self.audio_health.outputs = outputs;
        }
        // The stream may have been parked or replaced while the helper ran.
        let mut jack_route_restored = false;
        if let Some((stream, graph)) = probe.pending_output
            && let Some(driver) = self.driver.as_mut().or_else(|| self.parked_driver.as_mut().map(|p| &mut p.driver))
            && Arc::ptr_eq(driver.telemetry(), &stream)
        {
            driver.retry_jack_route(&graph);
            jack_route_restored = driver.info().jack_route.is_some();
        }
        if jack_route_restored {
            self.note_output_clock_reconfiguration("the JACK output route was restored.");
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

    fn choice(id: &str, label: &str) -> daw_engine::driver::DeviceChoice {
        daw_engine::driver::DeviceChoice {
            id: cpal::DeviceId::new(cpal::HostId::Alsa, id),
            label: label.into(),
        }
    }

    /// The real identities on the AIR machine, with their repeated display names.
    fn fixture_outputs() -> Vec<daw_engine::driver::DeviceChoice> {
        vec![
            choice("default", "Default ALSA Output (currently PulseAudio Sound Server)"),
            choice("sysdefault", "Default Audio Device"),
            choice("sysdefault:CARD=A6", "AIR 192 6, USB Audio\nDefault Audio Device"),
            choice("front:CARD=A6,DEV=0", "AIR 192 6, USB Audio\nFront output / input"),
            choice("hw:CARD=A6,DEV=0", "AIR 192 6, USB Audio\nDirect hardware device without any conversions"),
            choice("plughw:CARD=A6,DEV=0", "AIR 192 6, USB Audio\nHardware device with all software conversions"),
            choice("iec958:CARD=A6,DEV=0", "AIR 192 6, USB Audio\nIEC958 (S/PDIF) Digital Audio Output"),
            choice("usbstream:CARD=A6", "AIR 192 6\nUSB Stream Output"),
            choice("front:CARD=PCH,DEV=0", "HDA Intel PCH, ALC887-VD Analog\nFront output / input"),
            choice("hw:CARD=PCH,DEV=0", "HDA Intel PCH, ALC887-VD Analog\nDirect hardware device without any conversions"),
            choice("hw:CARD=PCH,DEV=1", "HDA Intel PCH, ALC887-VD Digital\nDirect hardware device without any conversions"),
            choice("hdmi:CARD=PCH,DEV=3", "HDA Intel PCH, HDMI 0\nHDMI Audio Output"),
            choice("surround51:CARD=NVidia,DEV=3", "HDA NVidia, HDMI 0\nHDMI Audio Output"),
        ]
    }

    #[test]
    fn h03_short_output_list_leads_with_auto_air_and_builtin_and_keeps_every_id() {
        let outputs = fixture_outputs();
        let menu = build_output_menu(&outputs, None, None, None);
        assert_eq!(menu.auto_label, "auto · Default ALSA Output (currently PulseAudio Sound Server)");
        assert_eq!(menu.primary.iter().map(|entry| entry.label.as_str()).collect::<Vec<_>>(),
            ["AIR 192|6 · USB Audio", "built-in audio · ALC887-VD Analog"]);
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
        assert_eq!(menu.all[0].shown(true), "AIR 192 6, USB Audio · front:CARD=A6,DEV=0");
    }

    #[test]
    fn h03_an_absent_pin_stays_identifiable_and_is_not_rewritten() {
        let outputs = fixture_outputs();
        let pin = cpal::DeviceId::new(cpal::HostId::Alsa, "hw:CARD=A6,DEV=0");
        let menu = build_output_menu(&outputs, Some(&pin), Some("AIR 192|6"), None);
        assert_eq!(menu.entry(&pin).unwrap().id, pin);
        assert!(!menu.entry(&pin).unwrap().unavailable);
        let gone: Vec<_> = outputs.into_iter().filter(|output| output.id != pin).collect();
        let menu = build_output_menu(&gone, Some(&pin), Some("AIR 192|6"), None);
        let entry = menu.pinned.as_ref().unwrap();
        assert_eq!(entry.id, pin);
        assert!(entry.unavailable);
        assert_eq!(entry.shown(true), "saved output · AIR 192|6 · hw:CARD=A6,DEV=0 (unavailable)");
        assert!(menu.auto_label.starts_with("auto · "));
    }

    #[test]
    fn h03_a_saved_virtual_pcm_is_promoted_once_with_its_exact_id() {
        let outputs = fixture_outputs();
        let pin = cpal::DeviceId::new(cpal::HostId::Alsa, "usbstream:CARD=A6");
        let menu = build_output_menu(&outputs, Some(&pin), None, None);
        assert_eq!(menu.pinned.as_ref().unwrap().id, pin);
        assert!(!menu.pinned.as_ref().unwrap().unavailable);
        assert_eq!(menu.identities().iter().filter(|id| **id == &pin).count(), 1);
    }

    #[test]
    fn h03_no_headphone_endpoint_is_invented() {
        let menu = build_output_menu(&fixture_outputs(), None, None, None);
        assert!(!menu.identities().iter().any(|id| id.id().to_lowercase().contains("headphone")));
        // An independently addressable headphone PCM is kept, but never promoted
        // over the main analog output.
        let mut outputs = fixture_outputs();
        outputs.push(choice("hw:CARD=A6,DEV=1", "AIR 192 6, USB Audio\nHeadphones"));
        let menu = build_output_menu(&outputs, None, None, None);
        assert_eq!(menu.primary[0].id.id(), "hw:CARD=A6,DEV=0");
        assert!(menu.all.iter().any(|entry| entry.id.id() == "hw:CARD=A6,DEV=1"));
    }

    #[test]
    fn h03_a_headphone_only_card_is_not_promoted_to_the_short_list() {
        let outputs = vec![
            choice("hw:CARD=A6,DEV=1", "AIR 192 6, USB Audio\nHeadphones"),
            choice("front:CARD=A6,DEV=1", "AIR 192 6, USB Audio\nHeadphones"),
        ];
        let menu = build_output_menu(&outputs, None, None, None);
        assert!(menu.primary.is_empty(), "nothing proves a headphone-only card is the main output");
        assert_eq!(menu.all.len(), 2, "both headphone identities stay reachable");
    }

    #[test]
    fn only_pulseaudio_itself_counts_as_holding_the_cards() {
        assert!(is_real_pulseaudio("Server Name: pulseaudio\nServer Version: 17.0\n"));
        assert!(!is_real_pulseaudio("Server Name: PulseAudio (on PipeWire 1.6.12)\n"));
        assert!(!is_real_pulseaudio(""));
    }

    #[test]
    fn h03_the_default_sink_description_is_read_from_pactl() {
        let info = "Server Name: PulseAudio\nDefault Sink: alsa_output.usb-M-Audio_AIR_192_6-00.analog-stereo\nDefault Source: alsa_input.x\n";
        let sinks = "Sink #0\n\tState: RUNNING\n\tName: alsa_output.usb-M-Audio_AIR_192_6-00.analog-stereo\n\tDescription: AIR 192 6 Analog Stereo\n\tDriver: module-alsa-card.c\nSink #1\n\tName: alsa_output.pci-0000_00_1f.3.iec958-stereo\n\tDescription: Built-in Audio Digital Stereo (IEC958)\n";
        assert_eq!(default_sink_description(info, sinks).as_deref(), Some("AIR 192 6 Analog Stereo"));
        // Only the sink the server names as default can supply the label.
        assert_eq!(default_sink_description("Default Sink: sink.gone\n", sinks), None);
        assert_eq!(default_sink_description("", sinks), None);
        assert_eq!(default_sink_description(info, "Sink #1\n\tName: other\n\tDescription: Wrong\n"), None);
    }

    #[test]
    fn h03_auto_names_the_sound_server_sink_only_when_alsa_default_is_pulseaudio() {
        let outputs = fixture_outputs();
        let menu = build_output_menu(&outputs, None, None, Some("AIR 192 6 Analog Stereo"));
        assert_eq!(menu.auto_label, "auto · AIR 192 6 Analog Stereo");
        assert!(menu.auto_help.contains("PulseAudio") && menu.auto_help.contains("AIR 192 6 Analog Stereo"));
        assert_eq!(build_output_menu(&outputs, None, None, None).auto_label,
            "auto · Default ALSA Output (currently PulseAudio Sound Server)");
        // A direct ALSA default is never reinterpreted through the sound server.
        let mut direct = outputs.clone();
        direct[0] = choice("default", "Default Audio Device");
        assert_eq!(build_output_menu(&direct, None, None, Some("AIR 192 6 Analog Stereo")).auto_label,
            "auto · Default Audio Device");
    }

    #[test]
    fn h03_device_order_does_not_change_the_short_list() {
        let outputs = fixture_outputs();
        let mut reversed = outputs.clone();
        reversed.reverse();
        let forward = build_output_menu(&outputs, None, None, None);
        let backward = build_output_menu(&reversed, None, None, None);
        let labels = |menu: &OutputMenu| menu.primary.iter().map(|entry| entry.label.clone()).collect::<Vec<_>>();
        assert_eq!(labels(&forward), labels(&backward));
        let identities = |menu: &OutputMenu| {
            let mut ids: Vec<String> = menu.identities().iter().map(|id| id.id().to_owned()).collect();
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
        let fixed = |requested, negotiated| {
            buffer_info(BufferSelection::Fixed, Some(requested), negotiated)
        };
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
                &buffer_info(BufferSelection::Unsupported { requested: 32, min: 64, max: 1024 }, None, None),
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
                &buffer_info(BufferSelection::Unsupported { requested: 256, min: 512, max: 4096 }, None, Some(1024)),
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
        assert!(parked_route_matches(Backend::PulseAudio, "PulseAudio", None));
        assert!(parked_route_matches(Backend::Jack, "Jack", None));
        // Requested PulseAudio fell back to ALSA: the cause is kept and the
        // route is retried rather than reused.
        assert!(!parked_route_matches(Backend::PulseAudio, "Alsa", Some("PulseAudio: no server")));
        // The actual backend alone is not enough without the cause.
        assert!(!parked_route_matches(Backend::PulseAudio, "Alsa", None));
        // A cause on the requested backend name is still a fallback.
        assert!(!parked_route_matches(Backend::Alsa, "Alsa", Some("Alsa: busy")));
    }

    #[test]
    fn ux18_callback_progress_distinguishes_pending_progressing_and_stalled() {
        let now = Instant::now();
        let timeout = Duration::from_secs(2);
        let (stalled, state) = callback_progress(None, 1, now, timeout);
        assert!(!stalled, "the first reading is pending, not stalled");
        let (stalled, state) = callback_progress(Some(state), 1, now + Duration::from_millis(500), timeout);
        assert!(!stalled);
        let (stalled, state) = callback_progress(Some(state), 2, now + Duration::from_millis(600), timeout);
        assert!(!stalled, "a new callback clears the watch");
        let (stalled, _) = callback_progress(Some(state), 2, now + Duration::from_secs(3), timeout);
        assert!(stalled, "no callback for longer than the timeout is a stall");
    }

    #[test]
    fn h03_the_saved_route_is_shown_apart_from_the_opened_one() {
        let pin = cpal::DeviceId::new(cpal::HostId::Alsa, "hw:CARD=A6,DEV=0");
        assert!(!saved_output_differs(None, Some("alsa:hw:CARD=A6,DEV=0")), "auto has no saved route");
        assert!(!saved_output_differs(Some(&pin), Some("alsa:hw:CARD=A6,DEV=0")));
        assert!(saved_output_differs(Some(&pin), Some("alsa:default")));
        assert!(saved_output_differs(Some(&pin), None), "no stream still names the saved choice");
    }

    /// One frame of the ALSA route controls with the given pointer keys.
    fn route_frame(ctx: &egui::Context, studio: &mut Studio, events: Vec<egui::Event>) -> egui::FullOutput {
        let modifiers = events.iter().find_map(|event| match event {
            egui::Event::Key { modifiers, .. } => Some(*modifiers),
            _ => None,
        }).unwrap_or_default();
        ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            events, modifiers, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.audio_route_controls(ui));
        })
    }

    /// Painted text and where its centre sits, so a test can click it.
    fn painted_text(output: &egui::FullOutput) -> Vec<(String, Pos2)> {
        output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some((
                text.galley.text().to_owned(),
                text.pos + text.galley.rect.center().to_vec2(),
            )),
            _ => None,
        }).collect()
    }

    fn pointer(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }
    }

    #[test]
    fn h03_the_grouped_output_menu_opens_and_selects_the_air_route() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.backend = Backend::Alsa;
        studio.audio_health.outputs = fixture_outputs();
        let first = route_frame(&ctx, &mut studio, vec![]);
        let combo = painted_text(&first).into_iter()
            .find(|(text, _)| text.starts_with("auto · "))
            .expect("the closed combo shows auto with its resolved pcm").1;
        route_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(combo)]);
        route_frame(&ctx, &mut studio, vec![pointer(combo, true)]);
        route_frame(&ctx, &mut studio, vec![pointer(combo, false)]);
        // The popup's contents are painted from the next frame on.
        let opened = route_frame(&ctx, &mut studio, vec![]);
        let shown = painted_text(&opened);
        for expected in ["AIR 192|6 · USB Audio", "built-in audio · ALC887-VD Analog"] {
            assert!(shown.iter().any(|(text, _)| text == expected), "{expected} missing from {shown:?}");
        }
        assert!(shown.iter().any(|(text, _)| text.starts_with("all outputs · ")));
        // Exact ids disambiguate the repeated display names under all outputs.
        assert!(shown.iter().any(|(text, _)| text.contains("front:CARD=A6,DEV=0")));
        let air = shown.iter().find(|(text, _)| text == "AIR 192|6 · USB Audio").unwrap().1;
        route_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(air)]);
        route_frame(&ctx, &mut studio, vec![pointer(air, true)]);
        route_frame(&ctx, &mut studio, vec![pointer(air, false)]);
        assert_eq!(studio.settings.alsa_output.as_ref().map(cpal::DeviceId::id), Some("hw:CARD=A6,DEV=0"));
    }

    #[test]
    fn h03_jack_identities_are_not_read_as_alsa_cards() {
        let jack = cpal::DeviceId::new(cpal::HostId::Jack, "output");
        assert_eq!(alsa_card(&jack), None);
        assert_eq!(alsa_card(&cpal::DeviceId::new(cpal::HostId::Alsa, "default")), None);
        assert_eq!(alsa_card(&cpal::DeviceId::new(cpal::HostId::Alsa, "hw:CARD=A6,DEV=0")), Some("A6"));
    }
}
