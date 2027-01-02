// SPDX-License-Identifier: GPL-3.0-or-later
// Audio stream health on the UI side (maturity 4): the buffer-size setting,
// the xrun counter and log, the "audio engine stopped" banner after a caught
// panic, device loss and its return, and the background sample-rate probe
// that replaced the per-Play `pactl` call. The audio thread only sets
// atomics (daw_engine::health); everything that logs or allocates is here.

use super::*;
use std::collections::BTreeMap;

/// Buffer sizes offered in Audio / MIDI devices.
const AUDIO_BUFFER_SIZES: [u32; 7] = [32, 64, 128, 256, 512, 1024, 2048];
/// How often the background probe re-reads devices and the server rate.
const DEVICE_PROBE_INTERVAL: Duration = Duration::from_secs(2);
const JACK_ROUTE_PROBE_INTERVAL: Duration = Duration::from_millis(400);

pub(super) fn audio_buffer_path() -> PathBuf {
    // A test that sets no folder must not reach the real settings.
    if cfg!(test) {
        let own = format!("rusty-test-config-{}", std::process::id());
        return std::env::temp_dir().join(own).join("audio-buffer-frames");
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(".config/rustie/audio-buffer-frames")
}

/// The saved buffer size, or 128 when unset or invalid.
pub(super) fn load_buffer_frames(path: &Path) -> u32 {
    saved_buffer_frames(path).unwrap_or(128)
}

pub(super) fn saved_buffer_frames(path: &Path) -> Option<u32> {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .filter(|frames| AUDIO_BUFFER_SIZES.contains(frames))
}

pub(super) fn save_buffer_frames(path: &Path, frames: u32) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    atomic_save_project(path, format!("{frames}\n").as_bytes())
}

/// One buffer's latency in milliseconds.
pub(super) fn buffer_latency_ms(frames: u32, rate: u32) -> f32 {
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
    Some(cpal::DeviceId::new(
        cpal::HostId::Alsa,
        format!("plughw:CARD={card},DEV={device}"),
    ))
}

pub(super) fn playback_route_status(
    backend: &str,
    route: Option<&daw_engine::driver::JackRoute>,
) -> String {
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
    let default_name = info
        .lines()
        .find_map(|line| line.trim().strip_prefix("Default Sink: "))?
        .trim();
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
    default_sink_description(
        &String::from_utf8_lossy(&info.stdout),
        &String::from_utf8_lossy(&sinks.stdout),
    )
}

/// True for PulseAudio itself. PipeWire's emulation reports
/// `PulseAudio (on PipeWire x.y.z)`.
fn is_real_pulseaudio(info: &str) -> bool {
    info.lines()
        .any(|line| line.trim() == "Server Name: pulseaudio")
}

fn pulseaudio_holds_the_cards() -> bool {
    command_output_within(
        Command::new("pactl").env("LC_ALL", "C").arg("info"),
        Duration::from_secs(2),
    )
    .is_some_and(|info| is_real_pulseaudio(&String::from_utf8_lossy(&info.stdout)))
}

const JACK_WITHOUT_CARDS: &str = "PulseAudio is holding the sound cards, so JACK has nowhere to play. choose the PulseAudio driver, or replace PulseAudio with pipewire-pulse.";

/// Shown wherever ALSA can be chosen while the saved output is a card.
pub(super) const ALSA_ONLY_FREE: &str = "alsa: only for a sound card that no other program uses.";

/// The named ALSA card an exact PCM identity belongs to, from `CARD=<name>`.
/// Virtual PCMs such as `default` have no card.
pub(super) fn alsa_card(id: &cpal::DeviceId) -> Option<&str> {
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
    } else if (lower.contains("hda intel")
        || lower.contains("built-in")
        || lower.contains("sof-hda"))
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
    let detail = output_first_line(label)
        .split_once(',')
        .map_or("", |(_, device)| device.trim());
    if detail.is_empty() {
        tag.to_owned()
    } else {
        format!("{tag} · {detail}")
    }
}

/// The ALSA device index in an exact PCM identity, for a stable choice.
pub(super) fn device_index(id: &cpal::DeviceId) -> u32 {
    id.id()
        .split(',')
        .find_map(|part| part.trim().strip_prefix("DEV="))
        .and_then(|index| index.parse().ok())
        .unwrap_or(0)
}

/// The representative PCM of one card: an analog raw hardware identity
/// first, then its plug/alias forms. The other aliases are not equivalent
/// and remain listed under all outputs. A card that only enumerates a
/// headphone endpoint is not promoted: nothing proves it is the main output.
fn primary_output<'a>(
    choices: &'a [daw_engine::driver::DeviceChoice],
    card: &str,
) -> Option<&'a daw_engine::driver::DeviceChoice> {
    let of_card = || {
        choices
            .iter()
            .filter(|choice| alsa_card(&choice.id) == Some(card))
    };
    let usable = || of_card().filter(|choice| !choice.label.to_lowercase().contains("headphone"));
    let analog = || {
        usable().filter(|choice| {
            let lower = choice.label.to_lowercase();
            !lower.contains("hdmi")
                && !lower.contains("digital")
                && !lower.contains("iec958")
                && !lower.contains("s/pdif")
        })
    };
    let pick = |choices: &mut dyn Iterator<Item = &'a daw_engine::driver::DeviceChoice>,
                prefix: &str| {
        choices
            .filter(|choice| choice.id.id().starts_with(prefix))
            .min_by_key(|choice| device_index(&choice.id))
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
pub(super) struct OutputEntry {
    pub(super) id: cpal::DeviceId,
    pub(super) label: String,
    pub(super) unavailable: bool,
}

impl OutputEntry {
    pub(super) fn shown(&self, exact: bool) -> String {
        let suffix = if self.unavailable {
            " (unavailable)"
        } else {
            ""
        };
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
pub(super) struct OutputMenu {
    pub(super) auto_label: String,
    pub(super) auto_help: String,
    pub(super) pinned: Option<OutputEntry>,
    pub(super) primary: Vec<OutputEntry>,
    pub(super) all: Vec<OutputEntry>,
}

impl OutputMenu {
    pub(super) fn entry(&self, id: &cpal::DeviceId) -> Option<&OutputEntry> {
        self.pinned
            .iter()
            .chain(&self.primary)
            .chain(&self.all)
            .find(|entry| entry.id == *id)
    }

    /// Every distinct identity in menu order, for tests and hit checks.
    #[cfg(test)]
    fn identities(&self) -> Vec<&cpal::DeviceId> {
        self.pinned
            .iter()
            .chain(&self.primary)
            .chain(&self.all)
            .map(|entry| &entry.id)
            .collect()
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
                Some(sink) => (
                    format!("auto · {sink}"),
                    format!("follows the system default: {pcm} → {sink}"),
                ),
                None => (
                    format!("auto · {pcm}"),
                    format!("follows the system default: {pcm}"),
                ),
            }
        }
        None => (
            "auto · system default".into(),
            "follows the system default output.".into(),
        ),
    };
    let mut menu = OutputMenu {
        auto_label,
        auto_help,
        ..OutputMenu::default()
    };
    let mut cards: Vec<(&'static str, &str)> = Vec::new();
    for choice in choices {
        let (Some(card), Some(tag)) = (alsa_card(&choice.id), recognizable_output(&choice.label))
        else {
            continue;
        };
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
        let label = choices
            .iter()
            .find(|choice| choice.id == *id)
            .map(|choice| format!("saved output · {}", output_first_line(&choice.label)))
            .or_else(|| lost_label.map(|label| format!("saved output · {label}")))
            .unwrap_or_else(|| format!("saved output · {}", id.id()));
        menu.pinned = Some(OutputEntry {
            id: id.clone(),
            label,
            unavailable: !known,
        });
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
    used: &BTreeMap<String, String>,
    exact: bool,
) {
    for entry in entries {
        // A card in use is greyed. Its short row says who uses it.
        let taken = alsa_card(&entry.id).and_then(|card| used.get(card));
        let text = match taken {
            Some(line) if !exact => line.clone(),
            _ => entry.shown(exact),
        };
        let row = egui::Button::selectable(selected == Some(&entry.id), text);
        let hover = format!("{} · {}", entry.label, entry.id);
        let response = ui
            .add_enabled(taken.is_none(), row)
            .on_hover_text(hover)
            .on_disabled_hover_text(taken.map_or("", String::as_str));
        if response.clicked() {
            *picked = Some(Some(entry.id.clone()));
            ui.close();
        }
    }
}

/// Who uses each card of the list. Looks only, so run it off the interface
/// thread.
fn used_cards(choices: &[daw_engine::driver::DeviceChoice]) -> BTreeMap<String, String> {
    let mut cards = BTreeMap::new();
    for choice in choices {
        if let Some(card) = alsa_card(&choice.id) {
            cards.entry(card).or_insert(&choice.id);
        }
    }
    cards
        .into_iter()
        .filter_map(|(card, id)| {
            let user = daw_engine::alsa_reserve::user(id)?;
            let label = daw_engine::alsa_reserve::card_label(id);
            let label = label.as_deref().unwrap_or(card);
            Some((card.to_owned(), format!("{label} · used by {user}")))
        })
        .collect()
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
pub(super) fn buffer_report(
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
        BufferSelection::Unsupported {
            requested: wanted,
            min,
            max,
        } => {
            let mut text = match configured {
                Some(configured) if configured != wanted => {
                    format!("set {configured}, asked {wanted}: neither offered ({min}-{max})")
                }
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
pub(super) fn observed_callback_range(
    health: &daw_engine::health::StreamHealth,
) -> Option<(u32, u32)> {
    let min = health.callback_frames_min.load(Ordering::Relaxed);
    let max = health.callback_frames_max.load(Ordering::Relaxed);
    (min > 0 && max >= min).then_some((min, max))
}

/// What the background probe found.
#[derive(Default)]
pub(super) struct DeviceProbe {
    pub(super) jack_destination: Option<String>,
    pub(super) jack_without_cards: bool,
    pub(super) jack_capture_channels: Option<usize>,
    pub(super) outputs: Option<(Backend, Vec<daw_engine::driver::DeviceChoice>)>,
    /// With `outputs`: the ALSA cards that are in use, and the row for each.
    pub(super) used_cards: BTreeMap<String, String>,
    /// The sound server's rate (PulseAudio/PipeWire), when it could be read.
    pub(super) server_rate: Option<u32>,
    /// The sound server's default sink description, when it could be read.
    pub(super) server_default: Option<String>,
    #[cfg(feature = "native-pipewire")]
    pub(super) pipewire_reachable: Option<bool>,
    pub(super) returned_output: Option<cpal::DeviceId>,
    pub(super) returned_capture: Option<daw_engine::driver::JackRoute>,
    pub(super) pending_output: Option<(
        Arc<daw_engine::EngineTelemetry>,
        daw_engine::driver::JackGraph,
    )>,
    pub(super) output_links: Option<(Arc<daw_engine::EngineTelemetry>, JackLinks)>,
}

#[derive(Clone)]
pub(super) struct LostOutput {
    pub(super) id: Option<cpal::DeviceId>,
    pub(super) label: String,
    pub(super) backend: Backend,
    pub(super) jack_route: Option<daw_engine::driver::JackRoute>,
}

impl LostOutput {
    /// Why Play does not start while the output is away.
    pub(super) fn refusal(&self) -> String {
        let label = &self.label;
        if self.backend == Backend::Jack {
            format!("{label} is not ready yet. press play when it is, or choose another output.")
        } else {
            format!(
                "waiting for playback output {label}. reconnect it or choose another audio route."
            )
        }
    }
}

/// UI-side audio health state.
#[derive(Default)]
pub(super) struct AudioHealthState {
    /// What the user still has to read about a lost device. Display only.
    pub(super) loss: Option<LossNotice>,
    pub(super) leaving_port: Option<LeavingPort>,
    /// The programs at the other end of the links that were just lost.
    jack_gone: String,
    /// The links that are loose while nothing plays, already reported.
    pub(super) jack_loose: Option<String>,
    /// What Play just did about links that had changed, for its status line.
    pub(super) jack_line: Option<String>,
    pub(super) jack_destination: Option<String>,
    /// The JACK graph has no playback ports because PulseAudio holds the cards.
    pub(super) jack_without_cards: bool,
    /// Xruns already logged for the current stream.
    logged_xruns: u64,
    logged_gaps: u64,
    /// Commands the engine's queues dropped, already reported.
    logged_dropped: u64,
    /// Telemetry identity, so a new stream restarts the log count.
    pub(super) stream: usize,
    /// Callback progress watch: stream identity, last count and when it last changed.
    pub(super) callback_watch: Option<(usize, u64, Instant)>,
    /// The open stream has stopped delivering callbacks.
    pub(super) stream_stalled: bool,
    /// The stall was already reported for this stream.
    pub(super) logged_stall: bool,
    /// A buffer change waiting for its first stream.
    pub(super) buffer_trial: Option<BufferTrial>,
    /// Set after a caught render panic until the user restarts audio.
    pub(super) engine_failed: bool,
    /// The output that disappeared; cleared when it is back.
    pub(super) lost_device: Option<LostOutput>,
    pub(super) pinned_output: Option<cpal::DeviceId>,
    pub(super) jack_output_to_restore: Option<daw_engine::driver::JackRoute>,
    pub(super) missing_jack_capture: Option<daw_engine::driver::JackRoute>,
    /// The lost engine process that was reported.
    pub(super) reported_engine: Option<i32>,
    /// Plug-ins whose sound could not be kept when their stream closed.
    pub(super) unkept_plugins: Vec<String>,
    #[cfg(test)]
    pub(super) test_engine_lost: bool,
    pub(super) jack_capture_to_restore: HashMap<u64, daw_engine::driver::JackRoute>,
    pub(super) outputs: Vec<daw_engine::driver::DeviceChoice>,
    pub(super) used_cards: BTreeMap<String, String>,
    pub(super) input_opening: Option<studio_input_open::OpeningInput>,
    pub(super) probe: Option<std::sync::mpsc::Receiver<DeviceProbe>>,
    pub(super) probed_at: Option<Instant>,
    /// Latest server rate from the probe; Play uses it instead of `pactl`.
    pub(super) server_rate: Option<u32>,
    /// Latest default sink description, so Auto can name the real device.
    pub(super) server_default: Option<String>,
    #[cfg(feature = "native-pipewire")]
    pub(super) pipewire_reachable: bool,
}

impl Studio {
    /// ALSA would open a card directly and take it from every other program.
    /// Its own default goes through the sound server and takes none.
    pub(super) fn alsa_takes_a_card(&self) -> bool {
        let output = self.settings.alsa_output.as_ref();
        output.is_some_and(|id| alsa_card(id).is_some())
    }

    /// The name of the card the open output has for itself, if it has one.
    pub(super) fn card_of_its_own(&self) -> Option<&str> {
        let driver = self.current_audio_driver()?;
        let id: cpal::DeviceId = driver.info().device_id.parse().ok()?;
        if alsa_card(&id).is_none() || driver.telemetry().health.stopped() {
            return None;
        }
        // An ALSA device is listed as "card, device".
        let listed = driver.info().device.split(',').next().map(str::trim);
        listed.filter(|name| !name.is_empty())
    }

    pub(super) fn audio_take_active(&self) -> bool {
        self.audio_take_present() || self.midi_take_present() || self.session_performance.is_some()
    }

    /// True while an audio recording take exists (`recorder` is set).
    pub(super) fn audio_take_present(&self) -> bool {
        self.recorder.is_some()
    }

    /// True while a MIDI take exists (`midi_take` is set).
    pub(super) fn midi_take_present(&self) -> bool {
        self.midi_take.is_some()
    }

    pub(super) fn driver_config(&self) -> DriverConfig {
        DriverConfig {
            sample_rate: self.sample_rate,
            backend_preference: self.backend,
            buffer_frames: self.buffer_frames,
            #[cfg(feature = "native-pipewire")]
            pipewire: self.pipewire.clone(),
            device_id: self
                .hardware_outputs
                .device
                .clone()
                .or_else(|| self.audio_health.pinned_output.clone())
                .or_else(|| {
                    if self.backend == Backend::Jack
                        && self.audio_health.jack_output_to_restore.is_some()
                    {
                        Some(cpal::DeviceId::new(cpal::HostId::Jack, "output"))
                    } else if self.backend == Backend::Alsa {
                        self.settings.alsa_output.clone()
                    } else {
                        None
                    }
                }),
            // Tests play into ALSA's null output, which never waits as a sound
            // card does. With real-time priority its callback would keep a
            // processor to itself and hold up the threads under test.
            promote_realtime: !cfg!(test),
            ..DriverConfig::default()
        }
    }

    /// The rate for the next stream: the rate chosen in Settings > AUDIO, or
    /// (AUTO) the sound server's rate. Uses the background probe's latest
    /// reading; only falls back to asking the server directly when nothing
    /// has been probed yet. JACK always runs at the server's rate.
    pub(super) fn play_sample_rate(&mut self) -> u32 {
        self.play_rate_and_jack_graph().0
    }

    /// The rate for the next stream, and the JACK graph it was read from, so
    /// that `acquire_driver` need not ask the server a second time.
    pub(super) fn play_rate_and_jack_graph(
        &mut self,
    ) -> (u32, Option<daw_engine::driver::JackGraph>) {
        if self.backend == Backend::Jack {
            if let Some(read) = daw_engine::driver::jack_rate_and_graph() {
                return read;
            }
        } else if let Some(rate) = self.settings.preferred_sample_rate {
            return (rate, None);
        }
        let rate = match self.audio_health.server_rate {
            Some(rate) => rate,
            None => {
                let rate = Self::negotiate_sample_rate();
                self.audio_health.server_rate = Some(rate);
                rate
            }
        };
        (rate, None)
    }

    /// True when each new stream picks its rate through `play_sample_rate`:
    /// PulseAudio and JACK follow their server. ALSA follows a fixed rate
    /// chosen in Settings, or keeps the current rate on AUTO.
    pub(super) fn follows_stream_rate(&self) -> bool {
        match self.backend {
            Backend::PulseAudio | Backend::Jack | Backend::PipeWire => true,
            _ => self.settings.preferred_sample_rate.is_some(),
        }
    }

    /// The rate the next stream will actually open at, including an AUTO
    /// server-rate probe that has not been applied to `sample_rate` yet.
    pub(super) fn effective_output_sample_rate(&mut self) -> u32 {
        if self.follows_stream_rate() {
            self.play_sample_rate()
        } else {
            self.sample_rate
        }
    }

    /// Central output-clock invalidation for device, route and configuration
    /// replacements. Queued intent bound to the old clock is canceled before
    /// any driver is retired.
    pub(super) fn note_output_clock_reconfiguration(&mut self, reason: &str) -> bool {
        self.audio_reconfig_generation = self.audio_reconfig_generation.wrapping_add(1);
        self.clear_publication_failure();
        self.cancel_queued_recording_for_audio_reconfiguration(reason)
    }

    pub(super) fn set_buffer_frames(&mut self, frames: u32) {
        let preference = self
            .settings
            .config_dir
            .as_ref()
            .map_or_else(audio_buffer_path, |dir| dir.join("audio-buffer-frames"));
        self.set_buffer_frames_at(frames, &preference);
    }

    fn set_buffer_frames_at(&mut self, frames: u32, preference: &Path) {
        #[cfg(feature = "native-pipewire")]
        let selecting_fixed = self.backend == Backend::PipeWire && !self.pipewire.fixed_quantum;
        #[cfg(not(feature = "native-pipewire"))]
        let selecting_fixed = false;
        if (frames == self.buffer_frames && !selecting_fixed)
            || !AUDIO_BUFFER_SIZES.contains(&frames)
            || self.settings.calibration_job.is_some()
        {
            return;
        }
        if self.audio_take_active() {
            self.error = Some("finish the take before changing the buffer size".into());
            return;
        }
        // Do not tear down a working route or cancel an intent if the
        // preference could not be committed. The previous file is atomic.
        let previous_saved = saved_buffer_frames(preference);
        if let Err(error) = save_buffer_frames(preference, frames) {
            self.error = Some(format!("could not save the buffer size: {error}"));
            return;
        }
        let previous_status = self.status.clone();
        let rewarm_stopped =
            !self.playing && self.driver.is_none() && self.plugin_starts.pending().is_none();
        self.begin_buffer_trial(frames, preference, previous_saved);
        self.note_output_clock_reconfiguration("the audio buffer changed.");
        self.clear_input_probes();
        self.buffer_frames = frames;
        #[cfg(feature = "native-pipewire")]
        {
            self.pipewire.fixed_quantum = true;
        }
        self.settings.calibration_status =
            Some("buffer request changed; confirm or measure this route's offset.".into());
        // Only the stream restarts; the project and graph stay as they are.
        self.drop_all_drivers();
        self.restart_for_edit();
        // An idle parked stream has no transport/monitor restart to reopen
        // it. Let the ordinary stopped warm-up run once with the new request.
        if rewarm_stopped
            && !self.playing
            && self.current_audio_driver().is_none()
            && self.plugin_starts.pending().is_none()
        {
            self.output_warm_attempted = false;
        }
        // Do not replace a restart failure or queued-intent explanation with
        // an implied successful device period. This is only the request.
        if self.error.is_none() && self.status == previous_status {
            self.status = format!(
                "buffer request {frames} frames ({:.1} ms block)",
                buffer_latency_ms(frames, self.sample_rate)
            );
        }
        // A restart above may already have failed to open.
        self.settle_buffer_trial();
    }

    /// Follow the sound server to a new rate. Media decoded at the old rate
    /// is kept (one previous rate only) and reused if the rate comes back.
    pub(super) fn switch_sample_rate(&mut self, rate: u32) {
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
            self.playhead_frame =
                RestartOrigin::new(self.playhead_frame, old, map).resolve(map, rate);
        }
    }

    /// Finalize a Session capture on the dead stream before probing the Pulse
    /// AUTO rate or restarting its output clock. The closures keep this order
    /// testable without querying or opening a live audio device.
    pub(super) fn restart_after_pulse_auto_stall(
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
                Some(restart_error) => {
                    format!("{publication_error}; audio restart: {restart_error}")
                }
                None => publication_error,
            });
        }
        (true, had_session_take)
    }

    /// Audio-device controls in the devices panel.
    pub(super) fn audio_output_controls(&mut self, ui: &mut egui::Ui) {
        ui.label(
            egui::RichText::new("AUDIO OUTPUT")
                .size(11.0)
                .color(STUDIO_DIM),
        );
        let mut frames = self.buffer_frames;
        let picked = ui
            .horizontal(|ui| {
                ui.label(egui::RichText::new("BUFFER").size(10.0).color(STUDIO_DIM));
                self.audio_buffer_picker(ui, "audio_buffer_frames", &mut frames)
                    .changed()
            })
            .inner;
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
        if picked {
            self.set_buffer_frames(frames);
        }
    }

    pub(super) fn clear_device_recovery(&mut self) {
        self.audio_health.lost_device = None;
        self.audio_health.leaving_port = None;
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

    pub(super) fn set_alsa_output(&mut self, id: Option<cpal::DeviceId>) {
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
        self.clear_input_probes();
        self.drop_all_drivers();
        self.output_warm_attempted = false;
        self.restart_stream();
    }

    pub(super) fn use_jack_default_connections(&mut self) {
        if self.backend != Backend::Jack
            || self.playing
            || self.audio_take_active()
            || self.settings.calibration_job.is_some()
        {
            return;
        }
        self.clear_device_recovery();
        self.error = None;
        self.status = "using jack default connections".into();
        self.note_output_clock_reconfiguration("the JACK output connections changed.");
        self.clear_input_probes();
        self.drop_all_drivers();
        self.output_warm_attempted = false;
    }

    /// Apply the result of an explicit JACK stereo CONNECT. A successful
    /// connection changes the output route and invalidates queued intent.
    pub(super) fn apply_jack_connect_result(&mut self, result: Result<(), String>) -> bool {
        self.audio_health.probed_at = None;
        match result {
            Ok(()) => {
                let canceled =
                    self.note_output_clock_reconfiguration("the JACK output connections changed.");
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
        self.audio_health
            .outputs
            .iter()
            .find(|choice| choice.id == *id)
            .map(|choice| output_first_line(&choice.label).to_owned())
            .or_else(|| {
                self.audio_health
                    .lost_device
                    .as_ref()
                    .filter(|lost| lost.id.as_ref() == Some(id))
                    .map(|lost| lost.label.clone())
            })
    }

    pub(super) fn audio_route_controls(&mut self, ui: &mut egui::Ui) {
        if self.backend == Backend::Alsa {
            let menu = build_output_menu(
                &self.audio_health.outputs,
                self.settings.alsa_output.as_ref(),
                self.pinned_output_label().as_deref(),
                self.audio_health.server_default.as_deref(),
            );
            let selected = self.settings.alsa_output.clone();
            let current = selected.as_ref().map_or_else(
                || menu.auto_label.clone(),
                |id| {
                    menu.entry(id).map_or_else(
                        || {
                            let suffix =
                                if menu.pinned.as_ref().is_some_and(|entry| entry.unavailable) {
                                    " (unavailable)"
                                } else {
                                    ""
                                };
                            format!("{}{suffix}", id.id())
                        },
                        |entry| entry.shown(false),
                    )
                },
            );
            let mut picked = None;
            let used = &self.audio_health.used_cards;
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
                        if menu.pinned.is_some() || !menu.primary.is_empty() || !menu.all.is_empty() {
                            eg_menu_note(ui, ALSA_ONLY_FREE);
                        }
                        output_menu_entries(ui, &mut picked, menu.pinned.iter(), selected.as_ref(), used, true);
                        if !menu.primary.is_empty() {
                            ui.separator();
                        }
                        output_menu_entries(ui, &mut picked, menu.primary.iter(), selected.as_ref(), used, false);
                        if !menu.all.is_empty() {
                            // A labelled section, not a collapsing header: a click
                            // inside a combo popup closes it, so a header could not
                            // stay open for a second choice.
                            ui.separator();
                            ui.label(eg_menu_title(&format!("all outputs · {}", menu.all.len())))
                                .on_hover_text("every enumerated pcm identity, including aliases and virtual devices, with its exact id.");
                            output_menu_entries(ui, &mut picked, menu.all.iter(), selected.as_ref(), used, true);
                        }
                    }).response
                    .help("ALSA OUTPUT", "auto follows the system default. the short list names recognizable hardware; all outputs keeps every exact pcm identity, including aliases and virtual devices.")
            });
            self.settings_anchor(ui, "output", combo.inner.rect);
            if self.current_audio_driver().is_none()
                && self.audio_health.lost_device.is_none()
                && self.hardware_outputs.device.is_none()
                && self.audio_health.pinned_output.is_none()
                && let Some(id) = selected.as_ref().and_then(matching_plughw)
                && self
                    .audio_health
                    .outputs
                    .iter()
                    .any(|choice| choice.id == id)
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
            if let Some(choice) = picked {
                self.set_alsa_output(choice);
            }
        }
        if self.backend == Backend::Jack
            && (self.audio_health.lost_device.is_some()
                || self.audio_health.jack_output_to_restore.is_some()
                || self.audio_health.missing_jack_capture.is_some()
                || !self.audio_health.jack_capture_to_restore.is_empty())
            && ui
                .add_enabled(
                    !self.playing
                        && !self.audio_take_active()
                        && self.settings.calibration_job.is_none(),
                    egui::Button::new("use jack default connections"),
                )
                .help(
                    "JACK DEFAULT CONNECTIONS",
                    "discard the saved connections and open the server's default ports.",
                )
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
            let actual = self
                .current_audio_driver()
                .map(|driver| driver.info().device_id.clone());
            if saved_output_differs(Some(&id), actual.as_deref()) {
                let label = self
                    .pinned_output_label()
                    .unwrap_or_else(|| id.id().to_string());
                eg_value_row(ui, "selected", &format!("{} · {}", id.id(), label)).on_hover_text(
                    format!("{pin} · the saved output is kept even while it is unavailable."),
                );
            }
        }
        if let Some(driver) = self
            .driver
            .as_ref()
            .or_else(|| self.parked_driver.as_ref().map(|driver| &driver.driver))
        {
            let info = driver.info();
            let route = info
                .jack_route
                .as_ref()
                .map(daw_engine::driver::JackRoute::peer_label);
            let actual = match route.as_deref() {
                Some("") => "awaiting manual jack connections",
                Some(peers) => peers,
                None if info.backend == "Jack" => {
                    "jack output unknown. check ports or restart audio."
                }
                None => &info.device_id,
            };
            // ALSA hardware and plug profiles can share a display name, so
            // the exact identity leads there; channels are named separately
            // from the device.
            let device = info.device.trim();
            let shown = if info.backend == "Jack" {
                actual.to_owned()
            } else if info.backend == "Alsa" {
                let identity = if info.device_id.is_empty() {
                    device
                } else {
                    &info.device_id
                };
                format!("{identity} · {}", output_channel_layout(info.channels))
            } else {
                device.to_owned()
            };
            eg_value_row(ui, "output", &shown).on_hover_text(format!(
                "{} · {} · {} · {}",
                info.backend,
                info.device,
                info.device_id,
                output_channel_layout(info.channels)
            ));
            if let Some(route) = &info.jack_route {
                let missing = route.unpatched_channels();
                if missing == 2
                    && info.channels == 2
                    && let Some(destination) = &self.audio_health.jack_destination
                {
                    let enabled = !self.playing
                        && !self.audio_take_active()
                        && self.settings.calibration_job.is_none();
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
                    ui.colored_label(
                        EG_AMBER,
                        if self.audio_health.jack_without_cards {
                            JACK_WITHOUT_CARDS
                        } else {
                            "connect the missing JACK outputs to playback ports in your patchbay."
                        },
                    );
                }
            }
        }
    }

    pub(super) fn audio_buffer_picker(
        &self,
        ui: &mut egui::Ui,
        id: &str,
        frames: &mut u32,
    ) -> egui::Response {
        let rate = self.sample_rate;
        let jack = self.backend == Backend::Jack;
        #[cfg(feature = "native-pipewire")]
        let managed = self.backend == Backend::PipeWire && !self.pipewire.fixed_quantum;
        #[cfg(not(feature = "native-pipewire"))]
        let managed = false;
        let label = if jack {
            "server controlled".into()
        } else if managed {
            "server managed".into()
        } else {
            format!("{frames} · {:.1} ms", buffer_latency_ms(*frames, rate))
        };
        ui.add_enabled_ui(!jack, |ui| {
            let picked = egui::ComboBox::from_id_salt(id).selected_text(label).show_ui(ui, |ui| { eg_menu_body(ui);
                let mut picked = false;
                for size in AUDIO_BUFFER_SIZES {
                    picked |= ui.selectable_value(frames, size,
                        format!("{size} frames · {:.1} ms", buffer_latency_ms(size, rate))).clicked();
                }
                picked
            });
            let mut response = picked.response;
            // Selecting the current row also expresses intent: on PipeWire
            // it switches server-managed quantum to the explicit fixed size.
            if picked.inner.unwrap_or(false) {
                response.mark_changed();
            }
            response
        }).inner.help("BUFFER SIZE", "smaller buffers lower delay but need more cpu. jack uses the server's period. native pipewire follows the server until you select a fixed size.")
    }

    /// The audio engine process was lost or could not be started, and the user
    /// has not gone on yet. Until then nothing starts the next one by itself.
    pub(super) fn engine_is_lost(&self) -> bool {
        #[cfg(test)]
        if self.audio_health.test_engine_lost {
            return true;
        }
        daw_engine::process::waits_for_user()
    }

    /// The open output is that of a lost engine process.
    pub(super) fn output_is_lost(&self) -> bool {
        self.current_audio_driver().is_some_and(|driver| {
            let health = &driver.telemetry().health;
            health.engine_lost.load(Ordering::Acquire)
        })
    }

    /// The user asked for something that needs the audio engine. Play and Record
    /// start it themselves. Process even a loss the health poll hasn't seen.
    pub(super) fn go_on_after_engine_loss(&mut self) {
        // The user can audition a note between the process exit and the
        // next health poll. Finish the stale stream and take before reopening.
        let lost = daw_engine::process::lost();
        if self.output_is_lost() || (lost.is_some() && lost != self.audio_health.reported_engine) {
            self.stop_after_engine_loss();
        }
        self.restart_after_engine_loss();
    }

    /// After closing the old streams: a hung engine may only now count as lost.
    pub(super) fn restart_after_engine_loss(&mut self) {
        self.audio_health.reported_engine =
            daw_engine::process::lost().or(self.audio_health.reported_engine);
        #[cfg(test)]
        {
            self.audio_health.test_engine_lost = false;
        }
        daw_engine::process::go_on(self.audio_health.reported_engine);
    }

    pub(super) fn stop_after_engine_loss(&mut self) {
        self.audio_health.reported_engine =
            daw_engine::process::lost().or(self.audio_health.reported_engine);
        eprintln!("[{}] the audio engine process ended", unix_now());
        let had_take = self.audio_take_present() || self.session_performance.is_some();
        self.stop_after_stream_failure();
        let outcome = if had_take {
            self.interrupted_take_outcome().unwrap_or_default()
        } else {
            String::new()
        };
        self.error = Some(
            format!(
                "the audio engine stopped. your project is safe; press play to go on. {outcome}"
            )
            .trim_end()
            .to_owned(),
        );
        self.status = "audio engine stopped".into();
    }

    /// Read the stream's health counters once per frame.
    pub(super) fn poll_audio_health(&mut self, ctx: &egui::Context) {
        self.poll_device_probe(ctx);
        self.poll_closing_plugins(ctx);
        // Whatever closed the stream has set its own message since.
        for unkept in std::mem::take(&mut self.audio_health.unkept_plugins) {
            self.error = Some(match self.error.take() {
                Some(error) => format!("{error} {unkept}"),
                None => unkept,
            });
        }
        // An input can be open without an output. And an output can outlast its
        // engine when an input has started the next one.
        let lost = daw_engine::process::lost();
        if self.output_is_lost() || (lost.is_some() && lost != self.audio_health.reported_engine) {
            self.stop_after_engine_loss();
            return;
        }
        let Some(driver) = self
            .driver
            .as_ref()
            .or_else(|| self.parked_driver.as_ref().map(|driver| &driver.driver))
        else {
            return;
        };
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
        let previous = self
            .audio_health
            .callback_watch
            .filter(|(watched, _, _)| *watched == stream)
            .map(|(_, count, at)| (count, at));
        let (stalled, (count, at)) =
            callback_progress(previous, callbacks, Instant::now(), Duration::from_secs(2));
        self.audio_health.callback_watch = Some((stream, count, at));
        self.audio_health.stream_stalled = stalled;
        driver.set_stalled(stalled);
        if stalled && !self.audio_health.logged_stall && !health.stopped() {
            self.audio_health.logged_stall = true;
            eprintln!(
                "[{}] audio output stalled: no callback for over 2 s",
                unix_now()
            );
            self.error = Some("audio output stopped delivering callbacks. your project is safe; press restart audio.".into());
            self.status = "audio output stalled".into();
            self.audio_health.engine_failed = true;
        }
        let explained = health.stopped();
        if stalled && !explained && !self.playing && self.session_performance.is_some() {
            // The transport watchdog only covers playback. After Stop, a dead
            // stream never confirms the end of the take, and the open take
            // would refuse an audio restart, a new take and undo. A panic or a
            // lost device is reported below and ends the take there.
            self.drop_all_drivers();
            return;
        }
        let dropped = dropped_commands(&telemetry);
        if dropped > self.audio_health.logged_dropped {
            eprintln!(
                "[{}] audio command queue full: {} dropped, {dropped} total",
                unix_now(),
                dropped - self.audio_health.logged_dropped
            );
            self.status = format!("audio engine queue full: {dropped} commands dropped");
            self.audio_health.logged_dropped = dropped;
        }
        let xruns = health.backend_xruns.load(Ordering::Relaxed);
        if xruns > self.audio_health.logged_xruns {
            let frames = health.last_buffer_frames.load(Ordering::Relaxed);
            eprintln!(
                "[{}] output backend xrun: {} new, {xruns} total, last callback {frames} frames at {} Hz",
                unix_now(),
                xruns - self.audio_health.logged_xruns,
                self.sample_rate
            );
            self.audio_health.logged_xruns = xruns;
        } else if xruns < self.audio_health.logged_xruns {
            self.audio_health.logged_xruns = xruns;
        }
        let gaps = health.timing_gaps.load(Ordering::Relaxed);
        if gaps > self.audio_health.logged_gaps {
            eprintln!(
                "[{}] output callback timing gaps: {} new, {gaps} total",
                unix_now(),
                gaps - self.audio_health.logged_gaps
            );
        }
        self.audio_health.logged_gaps = gaps;
        if health.panicked.load(Ordering::Acquire) {
            eprintln!("audio engine stopped: a panic was caught in the render callback");
            self.stop_after_stream_failure();
            self.audio_health.engine_failed = true;
            self.error = Some(
                "audio engine stopped: internal error. your project is safe; press restart audio."
                    .into(),
            );
            self.status = "audio engine stopped".into();
        } else if health.device_lost.load(Ordering::Acquire) {
            let id: Option<cpal::DeviceId> = info.device_id.parse().ok();
            let backend = match id.as_ref().map(cpal::DeviceId::host) {
                Some(cpal::HostId::Jack) => Backend::Jack,
                Some(cpal::HostId::Alsa) => Backend::Alsa,
                Some(cpal::HostId::PulseAudio) => Backend::PulseAudio,
                _ => self.backend,
            };
            let jack = (backend == Backend::Jack).then(|| health.output_loss());
            // JACK's output is one name for every port. What left has its own.
            let left = Some(std::mem::take(&mut self.audio_health.jack_gone))
                .filter(|clients| jack.is_some() && !clients.is_empty());
            let why = jack.map_or_else(String::new, |loss| {
                format!(", {loss:?} {}", left.as_deref().unwrap_or_default())
            });
            eprintln!(
                "Rusty playback output disconnected: {} ({}){}",
                info.device,
                info.device_id,
                why.trim_end()
            );
            let lost = LostOutput {
                id,
                label: left.unwrap_or_else(|| info.device.clone()),
                backend,
                jack_route: info.jack_route.clone(),
            };
            let had_take = self.audio_take_present() || self.session_performance.is_some();
            match jack {
                Some(loss) => {
                    self.note_jack_loss(lost.label.clone(), loss, had_take, Instant::now());
                }
                None => self.note_output_loss(lost.label.clone(), had_take),
            }
            self.stop_after_stream_failure();
            let outcome = if had_take {
                self.interrupted_take_outcome().unwrap_or_default()
            } else {
                String::new()
            };
            if backend == self.backend && backend != Backend::PulseAudio {
                self.audio_health.pinned_output = lost.id.clone();
            }
            self.audio_health.lost_device = Some(lost.clone());
            self.audio_health.probed_at = None; // probe right away
            let headline = match (jack, self.loss_notice_text()) {
                (Some(_), Some([headline, ..])) => headline,
                _ => format!(
                    "playback output \"{}\" disconnected. playback stopped.",
                    lost.label
                ),
            };
            self.error = Some(format!("{headline} {outcome}").trim_end().to_owned());
            self.name_loss_detail();
            self.status = if lost
                .id
                .as_ref()
                .is_some_and(|id| id.host() == cpal::HostId::Alsa && id.id() == "default")
            {
                "choose an alsa output in settings to resume".into()
            } else {
                "waiting for the playback output".into()
            };
            repaint::after(ctx, DEVICE_PROBE_INTERVAL);
        }
    }

    /// Stop everything after the stream died, keeping any take recorded
    /// so far.
    pub(super) fn stop_after_stream_failure(&mut self) {
        if self.backend == Backend::Jack
            && let Some(route) = self
                .driver
                .as_ref()
                .or_else(|| self.parked_driver.as_ref().map(|driver| &driver.driver))
                .and_then(|driver| driver.info().jack_route.clone())
        {
            self.audio_health.jack_output_to_restore = Some(route);
        }
        for (&track_id, probe) in &self.input_probes {
            if let Some(route) = probe
                .input
                .as_ref()
                .ok()
                .and_then(|input| input.stream.jack_route())
            {
                self.audio_health
                    .jack_capture_to_restore
                    .insert(track_id, route.clone());
            }
        }
        let active_jack_route = self.recorder.as_ref().and_then(|recording| {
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
        self.clear_input_probes();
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
        if self.audio_take_present() {
            self.finish_recording();
        }
        self.finish_midi_take();
    }

    /// RESTART AUDIO after a caught panic.
    pub(super) fn restart_audio(&mut self) {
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
        self.restart_after_engine_loss();
        self.output_warm_attempted =
            self.playing || self.any_audio_input_wanted() || !self.midi_connections.is_empty();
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
                    repaint::after(ctx, JACK_ROUTE_PROBE_INTERVAL);
                    return;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.audio_health.probe = None,
            }
        }
        // A parked stream alone does not need polling. While its routes are
        // visible, update them on the slower device-discovery interval.
        let monitoring = self.playing
            || self.audio_take_present()
            || self.any_audio_input_wanted()
            || !self.midi_connections.is_empty();
        let routes_visible = self.settings.open || self.show_devices;
        let (jack_output, jack_inputs) = if monitoring || routes_visible {
            let output = self
                .current_audio_driver()
                .filter(|driver| driver.info().backend == "Jack")
                .map(|driver| {
                    (
                        Arc::clone(driver.telemetry()),
                        driver.info().jack_route.clone(),
                    )
                });
            (output, self.jack_capture_routes())
        } else {
            (None, Vec::new())
        };
        let jack_active = jack_output.is_some() || !jack_inputs.is_empty();
        let list_outputs = self.backend == Backend::Alsa && routes_visible;
        let wanted = self.audio_health.lost_device.is_some()
            || self.audio_health.missing_jack_capture.is_some()
            || jack_active
            || list_outputs
            || (self.backend == Backend::PulseAudio && !self.playing && !self.audio_take_present());
        #[cfg(feature = "native-pipewire")]
        let wanted = wanted || self.settings.open;
        if !wanted || cfg!(test) {
            return;
        }
        let interval = if jack_active && monitoring {
            JACK_ROUTE_PROBE_INTERVAL
        } else {
            DEVICE_PROBE_INTERVAL
        };
        if self
            .audio_health
            .probed_at
            .is_some_and(|at| at.elapsed() < interval)
        {
            repaint::after(ctx, interval);
            return;
        }
        self.audio_health.probed_at = Some(Instant::now());
        let lost = self.audio_health.lost_device.clone();
        let missing_capture = self.audio_health.missing_jack_capture.clone();
        let read_rate = self.backend == Backend::PulseAudio;
        #[cfg(feature = "native-pipewire")]
        let pipewire = self.settings.open.then(|| self.pipewire.clone());
        let stopped = !self.playing && !self.audio_take_active();
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("rusty-device-probe".into())
            .spawn(move || {
                let graph = (jack_active
                    || missing_capture.is_some()
                    || lost
                        .as_ref()
                        .is_some_and(|lost| lost.backend == Backend::Jack))
                .then(daw_engine::driver::JackGraph::open)
                .flatten();
                let output_links = graph.as_ref().and_then(|graph| {
                    for (clock, route) in jack_inputs {
                        if !route.connected(graph) {
                            clock.note_device_failure();
                        }
                    }
                    jack_output.as_ref().and_then(|(telemetry, route)| {
                        let links = jack_links(route.as_ref()?, graph, stopped);
                        Some((Arc::clone(telemetry), links))
                    })
                });
                let outputs = list_outputs.then(|| {
                    (
                        Backend::Alsa,
                        daw_engine::driver::output_devices(Backend::Alsa),
                    )
                });
                let used_cards = outputs
                    .as_ref()
                    .map(|(_, choices)| used_cards(choices))
                    .unwrap_or_default();
                let returned_output = lost.and_then(|lost| {
                    let id = lost.id?;
                    let available = match lost.backend {
                        Backend::Jack => graph.as_ref().is_some_and(|graph| {
                            lost.jack_route
                                .as_ref()
                                .is_none_or(|route| route.endpoints_present(graph))
                        }),
                        Backend::Alsa if id.id() == "default" => false,
                        _ => {
                            if let Some((backend, choices)) = &outputs
                                && *backend == lost.backend
                            {
                                choices.iter().any(|choice| choice.id == id)
                            } else {
                                daw_engine::driver::output_devices(lost.backend)
                                    .iter()
                                    .any(|choice| choice.id == id)
                            }
                        }
                    };
                    available.then_some(id)
                });
                let probe = DeviceProbe {
                    jack_destination: graph
                        .as_ref()
                        .and_then(|graph| graph.stereo_destination.clone()),
                    jack_without_cards: graph
                        .as_ref()
                        .is_some_and(|graph| !graph.has_playback_ports())
                        && pulseaudio_holds_the_cards(),
                    jack_capture_channels: graph
                        .as_ref()
                        .map(|graph| graph.system_ports(true).map_or(0, |ports| ports.len())),
                    outputs,
                    used_cards,
                    server_rate: read_rate.then(Studio::negotiate_sample_rate),
                    server_default: list_outputs.then(sound_server_default).flatten(),
                    #[cfg(feature = "native-pipewire")]
                    pipewire_reachable: pipewire.map(|config| config.reachable()),
                    returned_output,
                    returned_capture: missing_capture.filter(|route| {
                        graph
                            .as_ref()
                            .is_some_and(|graph| route.endpoints_present(graph))
                    }),
                    pending_output: jack_output.and_then(|(telemetry, route)| match route {
                        None => Some((telemetry, graph?)),
                        Some(_) => None,
                    }),
                    output_links,
                };
                let _ = tx.send(probe);
            });
        if spawned.is_ok() {
            self.audio_health.probe = Some(rx);
        }
        repaint::after(ctx, interval);
    }

    pub(super) fn apply_device_probe(&mut self, probe: DeviceProbe) {
        #[cfg(feature = "native-pipewire")]
        if let Some(reachable) = probe.pipewire_reachable {
            self.audio_health.pipewire_reachable = reachable;
        }
        self.audio_health.jack_destination = probe.jack_destination;
        self.audio_health.jack_without_cards = probe.jack_without_cards;
        if self.backend == Backend::Jack
            && let Some(channels) = probe.jack_capture_channels
        {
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
        if let Some((backend, outputs)) = probe.outputs
            && backend == self.backend
        {
            self.audio_health.outputs = outputs;
            self.audio_health.used_cards = probe.used_cards;
        }
        // The stream may have been parked or replaced while the helper ran.
        let mut jack_route_restored = false;
        if let Some((stream, graph)) = probe.pending_output
            && let Some(driver) = self
                .driver
                .as_mut()
                .or_else(|| self.parked_driver.as_mut().map(|p| &mut p.driver))
            && Arc::ptr_eq(driver.telemetry(), &stream)
        {
            driver.retry_jack_route(&graph);
            jack_route_restored = driver.info().jack_route.is_some();
        }
        if jack_route_restored {
            self.note_output_clock_reconfiguration("the JACK output route was restored.");
        }
        let mut loose = None;
        match probe.output_links {
            Some((_, JackLinks::Moved(_))) => {
                self.settings.confirmed_input_calibrations.clear();
            }
            Some((_, JackLinks::Loose(clients))) => loose = Some(clients),
            Some((telemetry, JackLinks::Broken(loss, clients))) => {
                self.audio_health.jack_gone = clients;
                telemetry.health.lose_output(loss);
            }
            Some((_, JackLinks::Hold)) | None => {}
        }
        let loose_line =
            |clients: &String| format!("the link to \"{clients}\" is cut. play links it again.");
        if self.audio_health.jack_loose != loose {
            let told = self.audio_health.jack_loose.as_ref().map(loose_line);
            if let Some(line) = loose.as_ref().map(loose_line) {
                self.status = line;
            } else if told.as_ref() == Some(&self.status) {
                // The link is back, or the cord is in elsewhere.
                self.status = "ready".into();
            }
            self.audio_health.jack_loose = loose;
        }
        if let Some(returned) = probe.returned_capture
            && self
                .audio_health
                .missing_jack_capture
                .as_ref()
                .is_some_and(|current| current.same_stream(&returned))
        {
            self.audio_health.missing_jack_capture = None;
            self.status = "jack capture ports are back. press record to start a new take.".into();
        }
        let Some(lost) = self.audio_health.lost_device.as_ref() else {
            return;
        };
        if probe.returned_output.is_some() && probe.returned_output == lost.id {
            let label = lost.label.clone();
            // What a Play pressed too early was told is no longer true.
            if self.error == Some(lost.refusal()) {
                self.error = None;
            }
            self.audio_health.lost_device = None;
            let loss = self.audio_health.loss.as_ref();
            let cut = loss.is_some_and(LossNotice::link_was_cut);
            self.status = if loss.is_some_and(LossNotice::keeps_leaving) {
                format!("\"{label}\" is back for now.")
            } else if cut {
                format!("press play to link \"{label}\" again.")
            } else {
                format!("\"{label}\" is back. press play.")
            };
            // Reopen the MIDI monitoring stream right away. A link that somebody
            // may have taken out by hand waits for Play.
            if !cut && !self.midi_connections.is_empty() {
                self.start_monitor_driver();
            }
        }
    }

    /// Status-bar part: XRUN counter (click to reset) and the restart button.
    pub(super) fn audio_health_footer(&mut self, ui: &mut egui::Ui) {
        if let Some(driver) = self.current_audio_driver()
            && let Some(reason) = driver.fallback_reason()
        {
            ui.colored_label(
                EG_AMBER,
                format!(
                    "{} → {}",
                    backend_key(self.backend).to_uppercase(),
                    driver.info().backend.to_uppercase()
                ),
            )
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
        if driver.info().backend == "PipeWire" {
            return;
        }
        let telemetry = Arc::clone(driver.telemetry());
        let xruns = telemetry.health.backend_xruns.load(Ordering::Relaxed);
        let gaps = telemetry.health.timing_gaps.load(Ordering::Relaxed);
        let input_xruns = self
            .recorder
            .as_ref()
            .map_or(0, |take| take.clock.xruns.load(Ordering::Relaxed));
        let color = if xruns == 0 {
            STUDIO_DIM
        } else {
            Color32::from_rgb(255, 149, 141)
        };
        if ui.add(egui::Label::new(egui::RichText::new(format!("XRUN {xruns} · GAPS {gaps}")).small().color(color))
            .sense(Sense::click()))
            .help("XRUNS", "xrun counts playback backend reports. gaps counts inferred missed callback periods. click to reset both.")
            .clicked()
        {
            telemetry.health.reset_xruns();
            self.audio_health.logged_xruns = 0;
        }
        if self.audio_take_present() {
            ui.label(
                egui::RichText::new(format!("INPUT XRUN {input_xruns}"))
                    .small()
                    .color(STUDIO_DIM),
            )
            .help(
                "INPUT XRUNS",
                "capture backend reports for this take, where available.",
            );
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
#[path = "studio_audio_health_tests.rs"]
mod audio_health_tests;
