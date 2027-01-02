// SPDX-License-Identifier: GPL-3.0-or-later
// SETTINGS window: every app preference in one place (AUDIO, DEVICES,
// PLUG-INS, ARRANGEMENT, GENERAL). Preferences are small text files in ~/.config/rustie,
// one per setting, like hover-help and audio-buffer-frames. They are app
// state, not project state, so they are not undoable.

use super::*;

mod studio_settings_search;
use studio_settings_search::{Destination, Entry, MANUAL_URL, SEARCH};

/// Format the opened stream's telemetry, independently of a hardware driver.
fn stream_status_metrics(
    info: &daw_engine::driver::DriverInfo,
    telemetry: &EngineTelemetry,
    configured: u32,
    stalled: bool,
) -> String {
    let buffer = buffer_report(
        info,
        Some(configured),
        observed_callback_range(&telemetry.health),
        stalled,
    );
    let delay_us = telemetry
        .predicted_playback_delay_us
        .load(Ordering::Relaxed);
    let measured_frames = telemetry.health.last_buffer_frames.load(Ordering::Relaxed);
    // A block duration is not latency. Only the backend's timestamp gives
    // a callback-to-output prediction, and a stalled stream has no live value.
    let (label, milliseconds) = if delay_us > 0 {
        (
            if stalled {
                "LAST PREDICTED OUTPUT"
            } else {
                "PREDICTED OUTPUT"
            },
            delay_us as f32 / 1000.0,
        )
    } else if measured_frames > 0 {
        (
            if stalled {
                "LAST CALLBACK BLOCK"
            } else {
                "CALLBACK BLOCK"
            },
            buffer_latency_ms(measured_frames, info.sample_rate),
        )
    } else if let Some(frames) = info.negotiated_buffer_frames.filter(|frames| *frames > 0) {
        (
            "BACKEND BUFFER",
            buffer_latency_ms(frames, info.sample_rate),
        )
    } else {
        (
            "SET BUFFER",
            buffer_latency_ms(configured, info.sample_rate),
        )
    };
    let xruns = telemetry.health.backend_xruns.load(Ordering::Relaxed);
    let gaps = telemetry.health.timing_gaps.load(Ordering::Relaxed);
    let mut line = format!(
        "{} · {} HZ · {buffer} · {label} {milliseconds:.1} MS · XRUN {xruns} · GAPS {gaps}",
        info.backend.to_uppercase(),
        info.sample_rate
    );
    if info.backend != "PipeWire" {
        let xruns = telemetry.health.xruns.load(Ordering::Relaxed);
        line.push_str(&format!(" · TOTAL XRUN {xruns}"));
    }
    line
}

/// Fixed rates offered in Settings > AUDIO (AUTO follows the sound server).
const SETTINGS_SAMPLE_RATES: [u32; 4] = [44_100, 48_000, 88_200, 96_000];
pub(super) const AUDIO_DRIVER_CHOICES: [(Backend, &str, &str); 3] = [
    (
        Backend::Alsa,
        "ALSA",
        "talks to the sound card directly. lowest delay, but the card must be free.",
    ),
    (
        Backend::PulseAudio,
        "PULSEAUDIO",
        "plays through the desktop sound server. works alongside other apps.",
    ),
    (
        Backend::Jack,
        "JACK",
        "plays through standalone jack or pipewire-jack. the server sets the rate and buffer.",
    ),
];
/// Autosave counts offered in Settings > GENERAL.
const AUTOSAVE_KEEP_CHOICES: [usize; 4] = [3, 5, 10, 20];
pub(super) const MEDIA_BUDGET_MB: [usize; 5] = [256, 512, 1024, 2048, 4096];
pub(super) const DEFAULT_MEDIA_BUDGET_MB: usize = 2048;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SettingsSection {
    #[default]
    Audio,
    Devices,
    Midi,
    Plugins,
    Arrangement,
    General,
}

/// Which window edge the Library is pinned to (Settings > ARRANGEMENT).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LibrarySide {
    #[default]
    Left,
    Right,
}

impl LibrarySide {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

pub(super) const LIBRARY_SIDE_CHOICES: [(LibrarySide, &str, &str); 2] = [
    (
        LibrarySide::Left,
        "LEFT",
        "pin the library to the left edge of the window, beside the track names.",
    ),
    (
        LibrarySide::Right,
        "RIGHT",
        "pin the library to the right edge of the window.",
    ),
];
pub(super) const HOVER_MODE_CHOICES: [(HoverHelpMode, &str, &str); 3] = [
    (
        HoverHelpMode::Readout,
        "READOUT",
        "explain what the pointer is over in the readout at the top.",
    ),
    (
        HoverHelpMode::Tooltips,
        "TOOLTIPS",
        "classic floating tooltips; the readout is hidden.",
    ),
    (
        HoverHelpMode::Both,
        "BOTH",
        "the readout plus floating tooltips after a short rest.",
    ),
];

const AUTOMATION_RECORD_MODE_CHOICES: [(AutomationRecordMode, &str, &str); 2] = [
    (
        AutomationRecordMode::Touch,
        "TOUCH",
        "write while a knob is held; the curve reconnects on release.",
    ),
    (
        AutomationRecordMode::Latch,
        "LATCH",
        "keep writing the last knob value after release until the transport stops.",
    ),
];

/// A preference holding one path a line.
fn read_path_list(dir: Option<&Path>, name: &str) -> Vec<PathBuf> {
    read_pref(dir, name)
        .map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

/// The saved Library side. A missing, unreadable or unknown file means LEFT.
fn load_library_side(dir: Option<&Path>) -> LibrarySide {
    match read_pref(dir, "library-side").as_deref().map(str::trim) {
        Some("right") => LibrarySide::Right,
        _ => LibrarySide::Left,
    }
}

impl SettingsSection {
    pub(super) const ALL: [Self; 6] = [
        Self::Audio,
        Self::Devices,
        Self::Midi,
        Self::Plugins,
        Self::Arrangement,
        Self::General,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Audio => "AUDIO",
            Self::Devices => "DEVICES",
            Self::Midi => "MIDI",
            Self::Plugins => "PLUG-INS",
            Self::Arrangement => "ARRANGEMENT",
            Self::General => "GENERAL",
        }
    }

    pub(super) fn help(self) -> &'static str {
        match self {
            Self::Audio => "driver, sample rate, buffer size and the live stream status.",
            Self::Devices => "recording input of the audio track and the midi keyboard.",
            Self::Midi => "computer keyboard, midi learn and live midi input.",
            Self::Plugins => {
                "folders rusty searches for plug-ins, your own folders and what the scan found."
            }
            Self::Arrangement => "where the library menu sits: left or right of the arrangement.",
            Self::General => {
                "hover help, autosaves, delete warnings, the scale highlight and the default template."
            }
        }
    }
}

/// App preferences and the window that edits them.
pub(super) struct AppSettings {
    pub(super) open: bool,
    pub(super) section: SettingsSection,
    /// Folder holding the preference files. None in unit tests, so tests
    /// never write to the real home folder unless they point it at a
    /// temporary folder.
    pub(super) config_dir: Option<PathBuf>,
    pub(super) input_calibrations: InputCalibrations,
    pub(super) confirmed_input_calibrations: BTreeSet<String>,
    pub(super) calibration_job: Option<CalibrationJob>,
    pub(super) calibration_status: Option<String>,
    pub(super) alsa_output: Option<cpal::DeviceId>,
    /// None = AUTO: follow the sound server.
    pub(super) preferred_sample_rate: Option<u32>,
    pub(super) media_streaming: bool,
    pub(super) media_budget_mb: usize,
    pub(super) autosave_keep: usize,
    /// A whole-song export keeps the ending. Off only when the user chose it.
    pub(super) export_ending: bool,
    /// Template folder name used for a fresh launch; empty = the built-in
    /// starter project. Additive preference file: no project schema change.
    pub(super) default_template: String,
    /// The template list was scanned since Settings last opened. Never a
    /// per-frame scan: the folder is read once per opening.
    templates_loaded: bool,
    /// Plug-in folders the user added, scanned after the standard ones.
    pub(super) plugin_folders: Vec<PathBuf>,
    /// Folders the user added to the Library.
    pub(super) library_places: Vec<PathBuf>,
    /// Window edge the Library panel is pinned to.
    pub(super) library_side: LibrarySide,
    /// How armed automation follows a knob (190): touch or latch.
    pub(super) automation_record_mode: AutomationRecordMode,
    /// Whether Rusty asks before it removes a channel or a menu deletes a clip.
    pub(super) delete_warnings: DeleteWarnings,
    /// Colour of the piano roll's scale highlight.
    pub(super) scale_tint: ScaleTint,
    pub(super) query: String,
    pub(super) results: Vec<usize>,
    focus_search: bool,
    highlight: Option<(&'static str, Option<f64>)>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            open: false,
            section: SettingsSection::default(),
            config_dir: None,
            input_calibrations: BTreeMap::new(),
            confirmed_input_calibrations: BTreeSet::new(),
            calibration_job: None,
            calibration_status: None,
            alsa_output: None,
            preferred_sample_rate: None,
            media_streaming: true,
            export_ending: true,
            media_budget_mb: DEFAULT_MEDIA_BUDGET_MB,
            autosave_keep: AUTOSAVE_KEEP_DEFAULT,
            default_template: String::new(),
            templates_loaded: false,
            plugin_folders: Vec::new(),
            library_places: Vec::new(),
            library_side: LibrarySide::default(),
            automation_record_mode: AutomationRecordMode::default(),
            delete_warnings: DeleteWarnings::default(),
            scale_tint: ScaleTint::default(),
            query: String::new(),
            results: Vec::new(),
            focus_search: false,
            highlight: None,
        }
    }
}

/// ~/.config/rustie, or None in unit tests.
pub(super) fn default_config_dir() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config/rustie"))
}

pub(super) fn read_pref(dir: Option<&Path>, name: &str) -> Option<String> {
    fs::read_to_string(dir?.join(name)).ok()
}

pub(super) fn write_pref(dir: Option<&Path>, name: &str, contents: &str) -> Result<(), String> {
    let Some(dir) = dir else { return Ok(()) };
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    fs::write(dir.join(name), contents).map_err(|e| e.to_string())
}

pub(super) fn backend_key(backend: Backend) -> &'static str {
    match backend {
        Backend::Alsa => "alsa",
        Backend::PulseAudio => "pulseaudio",
        Backend::Jack => "jack",
        Backend::PipeWire => "pipewire",
    }
}

/// The saved audio driver, if any.
pub(super) fn load_backend(dir: Option<&Path>) -> Option<Backend> {
    match read_pref(dir, "audio-backend")?.trim() {
        "alsa" => Some(Backend::Alsa),
        "pulseaudio" => Some(Backend::PulseAudio),
        "jack" => Some(Backend::Jack),
        "pipewire" => Some(Backend::PipeWire),
        _ => None,
    }
}

impl AppSettings {
    pub(super) fn load(config_dir: Option<PathBuf>) -> Self {
        let dir = config_dir.as_deref();
        let preferred_sample_rate = read_pref(dir, "sample-rate")
            .and_then(|text| text.trim().parse().ok())
            .filter(|rate| SETTINGS_SAMPLE_RATES.contains(rate));
        let media_streaming =
            read_pref(dir, "media-streaming").as_deref().map(str::trim) != Some("0");
        let media_budget_mb = read_pref(dir, "media-budget-mb")
            .and_then(|text| text.trim().parse().ok())
            .filter(|mb| MEDIA_BUDGET_MB.contains(mb))
            .unwrap_or(DEFAULT_MEDIA_BUDGET_MB);
        let autosave_keep = read_pref(dir, "autosave-keep")
            .and_then(|text| text.trim().parse().ok())
            .filter(|keep| AUTOSAVE_KEEP_CHOICES.contains(keep))
            .unwrap_or(AUTOSAVE_KEEP_DEFAULT);
        let export_ending = read_pref(dir, "export-ending").as_deref().map(str::trim) != Some("0");
        let default_template = read_pref(dir, "default-template")
            .map(|text| text.trim().to_string())
            .filter(|slug| !slug.is_empty() && *slug == template_slug(slug))
            .unwrap_or_default();
        let plugin_folders = read_path_list(dir, "plugin-folders");
        let library_places = read_path_list(dir, "library-places");
        let library_side = load_library_side(dir);
        let automation_record_mode = match read_pref(dir, "automation-record-mode")
            .as_deref()
            .map(str::trim)
        {
            Some("latch") => AutomationRecordMode::Latch,
            _ => AutomationRecordMode::Touch,
        };
        let input_calibrations = load_input_calibrations(dir);
        let alsa_output = read_pref(dir, "alsa-output")
            .and_then(|text| text.trim().parse::<cpal::DeviceId>().ok())
            .filter(|id| id.host() == cpal::HostId::Alsa && !id.id().is_empty());
        let delete_warnings = DeleteWarnings::load(dir);
        let scale_tint = load_scale_tint(dir);
        Self {
            config_dir,
            input_calibrations,
            alsa_output,
            preferred_sample_rate,
            media_streaming,
            media_budget_mb,
            autosave_keep,
            export_ending,
            default_template,
            plugin_folders,
            library_places,
            library_side,
            automation_record_mode,
            delete_warnings,
            scale_tint,
            ..Self::default()
        }
    }

    pub(super) fn save(&self, name: &str, contents: &str) -> Result<(), String> {
        write_pref(self.config_dir.as_deref(), name, contents)
    }

    pub(super) fn media_budget_bytes(&self) -> usize {
        self.media_budget_mb * 1024 * 1024
    }
}

/// Where the audio engine runs; not a claim about its current scheduling.
fn engine_note(own_process: bool) -> &'static str {
    if own_process {
        " · OWN PROCESS"
    } else {
        " · IN THE APP"
    }
}

impl Studio {
    pub(super) fn offer_native_pipewire(&self) -> bool {
        #[cfg(not(feature = "native-pipewire"))]
        {
            false
        }
        #[cfg(feature = "native-pipewire")]
        {
            self.audio_health.pipewire_reachable
                || self
                    .current_audio_driver()
                    .is_some_and(|driver| driver.pipewire_capture().is_some())
        }
    }

    pub(super) fn open_settings(&mut self, section: SettingsSection) {
        self.settings.open = true;
        self.settings.section = section;
        self.settings.query.clear();
        self.settings.highlight = None;
    }

    /// The top-bar SETTINGS key, Ctrl+, and F3 (which goes to DEVICES).
    pub(super) fn toggle_settings(&mut self, section: Option<SettingsSection>) {
        match section {
            Some(section) if !self.settings.open || self.settings.section != section => {
                self.open_settings(section);
            }
            None if !self.settings.open => self.settings.open = true,
            _ => self.settings.open = false,
        }
    }

    pub(super) fn settings_shortcuts(&mut self, ctx: &egui::Context) {
        let search = ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::F1)
                | input.consume_key(egui::Modifiers::COMMAND, egui::Key::Slash)
        });
        if search {
            self.settings.open = true;
            self.settings.focus_search = true;
        }
        let (comma, f3) = ctx.input(|input| {
            (
                pressed_with(input, egui::Key::Comma, |with| with.command),
                pressed_with(input, egui::Key::F3, |with| !with.any()),
            )
        });
        if comma {
            self.toggle_settings(None);
        }
        if f3 {
            self.toggle_settings(Some(SettingsSection::Devices));
        }
    }

    /// Change the audio driver, remember it and reopen the stream.
    pub(super) fn set_backend(&mut self, backend: Backend) {
        if backend == self.backend || self.settings.calibration_job.is_some() {
            return;
        }
        if self.audio_take_active() {
            self.error = Some("finish the take before changing the audio driver".into());
            return;
        }
        self.note_output_clock_reconfiguration("the audio driver changed.");
        self.capture_devices = None;
        self.capture_refresh = None;
        self.clear_input_probes();
        self.auto_inputs.clear();
        self.pending_audio_add = None;
        self.input_monitors.0.clear();
        self.audio_health.loss = None;
        self.session_input_channels.clear();
        self.hardware_outputs = HardwareOutputRouting::default();
        self.settings.confirmed_input_calibrations.clear();
        self.clear_device_recovery();
        self.backend = backend;
        if let Err(error) = self.settings.save("audio-backend", backend_key(backend)) {
            self.error = Some(format!("could not save the audio driver: {error}"));
        }
        self.drop_all_drivers();
        self.output_warm_attempted =
            self.playing || self.any_audio_input_wanted() || !self.midi_connections.is_empty();
        self.restart_stream();
    }

    /// AUTO (None) or a fixed rate. The stream restarts the same way as for
    /// a buffer change; media is re-decoded through `switch_sample_rate`.
    pub(super) fn set_preferred_sample_rate(&mut self, rate: Option<u32>) {
        if rate == self.settings.preferred_sample_rate
            || rate.is_some_and(|rate| !SETTINGS_SAMPLE_RATES.contains(&rate))
            || self.settings.calibration_job.is_some()
        {
            return;
        }
        if self.audio_take_active() {
            self.error = Some("finish the take before changing the sample rate".into());
            return;
        }
        self.note_output_clock_reconfiguration("the audio sample rate preference changed.");
        self.settings.preferred_sample_rate = rate;
        let text = rate.map_or("auto".to_string(), |rate| rate.to_string());
        if let Err(error) = self.settings.save("sample-rate", &format!("{text}\n")) {
            self.error = Some(format!("could not save the sample rate: {error}"));
        }
        self.drop_all_drivers();
        if self.follows_stream_rate() {
            let next = self.play_sample_rate();
            self.switch_sample_rate(next);
        }
        self.restart_for_edit();
        self.status = match rate {
            Some(rate) => format!("sample rate {rate} Hz"),
            None => "sample rate follows the sound server".into(),
        };
    }

    fn set_autosave_keep(&mut self, keep: usize) {
        if keep == self.settings.autosave_keep || !AUTOSAVE_KEEP_CHOICES.contains(&keep) {
            return;
        }
        self.settings.autosave_keep = keep;
        if let Err(error) = self.settings.save("autosave-keep", &format!("{keep}\n")) {
            self.error = Some(format!("could not save the autosave count: {error}"));
        }
    }

    pub(super) fn set_export_ending(&mut self, keep: bool) {
        self.settings.export_ending = keep;
        if let Err(error) = self
            .settings
            .save("export-ending", if keep { "1\n" } else { "0\n" })
        {
            self.error = Some(format!("could not save the export ending choice: {error}"));
        }
    }

    /// Choose which template a fresh launch opens ("" = starter project).
    pub(super) fn set_default_template(&mut self, slug: &str) {
        if slug == self.settings.default_template {
            return;
        }
        if !slug.is_empty() && slug != template_slug(slug) {
            return;
        }
        self.settings.default_template = slug.to_string();
        if let Err(error) = self.settings.save("default-template", &format!("{slug}\n")) {
            self.error = Some(format!("Could not save the default template: {error}"));
        }
    }

    pub(super) fn add_library_place(&mut self, folder: PathBuf) {
        if self.sample_roots.contains(&folder) {
            self.rescan_library();
            return;
        }
        self.queue_place_change(PlaceChange::Add(folder));
    }

    pub(super) fn remove_library_place(&mut self, folder: &Path) {
        self.queue_place_change(PlaceChange::Remove(folder.to_owned()));
    }

    fn queue_place_change(&mut self, change: PlaceChange) {
        if self.library.workers.is_none() {
            self.rescan_library();
        }
        let Some(dir) = &self.settings.config_dir else {
            self.library.save_failed = true;
            self.error = Some("can't save library folders. check your home directory.".into());
            return;
        };
        self.queue_library_save(LibrarySave::SavePlace(change, dir.join("library-places")));
    }

    fn save_plugin_folders(&mut self) {
        let text: String = self
            .settings
            .plugin_folders
            .iter()
            .map(|folder| format!("{}\n", folder.display()))
            .collect();
        if let Err(error) = self.settings.save("plugin-folders", &text) {
            self.error = Some(format!("could not save the plug-in folders: {error}"));
        }
    }

    /// Add a folder to the plug-in scan, remember it and rescan.
    fn add_plugin_folder(&mut self, folder: PathBuf) {
        if self.settings.plugin_folders.contains(&folder) {
            return;
        }
        self.settings.plugin_folders.push(folder);
        self.save_plugin_folders();
        self.refresh_library();
        self.status = format!("{} plug-ins found", self.plugin_catalog.paths().len());
    }

    fn remove_plugin_folder(&mut self, folder: &Path) {
        let before = self.settings.plugin_folders.len();
        self.settings.plugin_folders.retain(|known| known != folder);
        if self.settings.plugin_folders.len() != before {
            self.save_plugin_folders();
            self.refresh_library();
        }
    }

    /// The live stream line: backend · rate · buffer · latency · xruns, and
    /// whether it is a warning (the device does not run at the chosen rate).
    fn audio_status_line(&self) -> (String, bool) {
        let wanted = self
            .settings
            .preferred_sample_rate
            .filter(|_| self.backend != Backend::Jack);
        let Some(driver) = self.current_audio_driver() else {
            let rate = wanted.unwrap_or(self.sample_rate);
            return (
                format!(
                    "IDLE · {rate} HZ · {} FRAMES · OPENS ON PLAY",
                    self.buffer_frames
                ),
                false,
            );
        };
        let info = driver.info();
        let telemetry = driver.telemetry();
        let mut line = stream_status_metrics(
            info,
            telemetry,
            self.buffer_frames,
            self.audio_health.stream_stalled,
        );
        line.push_str(engine_note(driver.in_own_process()));
        // The device may run at another rate than asked: ALSA opens what it
        // can, PulseAudio resamples to the server's rate.
        let server = if info.sample_rate != wanted.unwrap_or(info.sample_rate) {
            Some(info.sample_rate)
        } else if self.backend == Backend::PulseAudio {
            self.audio_health
                .server_rate
                .filter(|rate| wanted.is_some_and(|wanted| wanted != *rate))
        } else {
            None
        };
        if let Some(server) = server {
            line.push_str(&format!(" · SERVER RUNS AT {server} HZ"));
        }
        (line, server.is_some())
    }

    pub(super) fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings.open {
            // The next time the window opens it rescans the template folder once.
            self.settings.templates_loaded = false;
            // Or the first key after it opens again would become that note's.
            self.computer_key_remap = None;
            return;
        }
        let mut open = true;
        let raise = self.settings.focus_search;
        let window = eg_window("settings")
            .id(egui::Id::new("settings_window"))
            .default_size(Vec2::new(720.0, 480.0))
            .resizable(true)
            .collapsible(false)
            .open(&mut open)
            .show(ctx, |ui| {
                help_region(ui, ui.max_rect(), "SETTINGS");
                let enter = self.settings_search_field(ui);
                if !self.settings.query.trim().is_empty() {
                    if let Some(entry) = self.settings_search_results(ui, enter) {
                        match entry.destination {
                            Destination::Setting(section, target) => {
                                self.open_settings(section);
                                self.settings.highlight = target.map(|title| (title, None));
                                ctx.request_repaint();
                            }
                            Destination::Manual => ctx.open_url(egui::OpenUrl::new_tab(MANUAL_URL)),
                            Destination::Explanation | Destination::Shortcut => {}
                        }
                    }
                    return;
                }
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        for section in SettingsSection::ALL {
                            if eg_key(
                                ui,
                                ("settings-section", section.label()),
                                Vec2::new(104.0, 30.0),
                                section.label(),
                                self.settings.section == section,
                                EgKeyStyle::Toggle,
                            )
                            .help(section.label(), section.help())
                            .clicked()
                            {
                                self.open_settings(section);
                            }
                            ui.add_space(4.0);
                        }
                    });
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .id_salt(("settings_scroll", self.settings.section.label()))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            // The scroll area inherits the row's horizontal
                            // layout; the pages stack top to bottom.
                            ui.vertical(|ui| match self.settings.section {
                                SettingsSection::Audio => self.settings_audio(ui),
                                SettingsSection::Devices => self.settings_devices(ui),
                                SettingsSection::Midi => self.settings_midi(ui),
                                SettingsSection::Plugins => self.settings_plugins(ui),
                                SettingsSection::Arrangement => self.settings_arrangement(ui),
                                SettingsSection::General => self.settings_general(ui),
                            });
                        });
                });
            });
        if raise && let Some(window) = window {
            ctx.move_to_top(window.response.layer_id);
        }
        self.settings.open &= open;
    }

    fn settings_search_field(&mut self, ui: &mut egui::Ui) -> bool {
        // Build the immutable word index before the first keystroke.
        std::sync::LazyLock::force(&SEARCH);
        let id = ui.make_persistent_id("settings_search");
        let field = ui
            .add(
                egui::TextEdit::singleline(&mut self.settings.query)
                    .text_color(EG_BONE)
                    .id(id)
                    .desired_width(ui.available_width())
                    .hint_text("search settings, help, and shortcuts…"),
            )
            .help(
                "SETTINGS SEARCH",
                "search by keyword. press enter to open the first matching setting.",
            );
        if ui.is_visible() && std::mem::take(&mut self.settings.focus_search) {
            field.request_focus();
        }
        if field.changed() {
            self.settings.results = SEARCH.find(&self.settings.query);
        }
        ui.separator();
        field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter))
    }

    fn settings_search_results(&self, ui: &mut egui::Ui, enter: bool) -> Option<Entry> {
        let mut selected = None;
        egui::ScrollArea::vertical()
            .id_salt(("settings_results", &self.settings.query))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.settings.results.is_empty() {
                    ui.label("no matches.");
                }
                for (rank, &index) in self.settings.results.iter().enumerate() {
                    let entry = SEARCH.entries[index];
                    let (section, action) = match entry.destination {
                        Destination::Setting(section, _) => {
                            (section.label(), Some("jump to setting"))
                        }
                        Destination::Manual => ("MANUAL", Some("open manual")),
                        Destination::Explanation => ("HOVER HELP", None),
                        Destination::Shortcut => ("SHORTCUT", None),
                    };
                    let (rect, _) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 25.0), Sense::hover());
                    let painter = ui.painter_at(rect);
                    eg_lcd_backdrop(&painter, rect);
                    painter.text(
                        rect.left_center() + Vec2::new(8.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        entry.title,
                        eg_mono(11.0),
                        EG_EMBER,
                    );
                    eg_scanlines(&painter, rect);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(section)
                                .font(eg_mono(9.0))
                                .color(EG_ASH),
                        );
                        if let Some(action) = action
                            && (ui.link(action).help("OPEN SEARCH RESULT", action).clicked()
                                || (enter
                                    && rank == 0
                                    && matches!(entry.destination, Destination::Setting(..))))
                        {
                            selected = Some(entry);
                        }
                    });
                    if !entry.body.is_empty() {
                        ui.label(entry.body);
                    }
                    ui.add_space(6.0);
                }
            });
        selected
    }

    pub(super) fn settings_anchor(&mut self, ui: &egui::Ui, title: &str, rect: Rect) {
        let Some((target, started)) = &mut self.settings.highlight else {
            return;
        };
        if *target != title {
            return;
        }
        let now = ui.input(|input| input.time);
        if started.is_none() {
            ui.scroll_to_rect(rect, Some(egui::Align::Center));
        }
        let elapsed = now - *started.get_or_insert(now);
        if elapsed < 1.1 {
            let opacity = (1.0 - elapsed / 1.1) as f32;
            ui.painter().rect_stroke(
                rect.expand(2.0),
                3.0,
                Stroke::new(2.0_f32, EG_EMBER.gamma_multiply(opacity)),
                egui::StrokeKind::Inside,
            );
            ui.ctx().request_repaint();
        } else {
            self.settings.highlight = None;
        }
    }

    fn settings_audio(&mut self, ui: &mut egui::Ui) {
        if self.settings.calibration_job.is_some() {
            self.settings_input_calibration(ui);
            return;
        }
        let recording = self.audio_take_active();
        eg_group_row(ui, "driver", None);
        ui.add_space(4.0);
        let mut backend = None;
        let driver = ui.horizontal_wrapped(|ui| {
            let pipewire = self.offer_native_pipewire().then_some((Backend::PipeWire, "PIPEWIRE (new)",
                "Use native stereo PipeWire. If the route cannot open, Rusty tries the existing drivers."));
            for (choice, label, help) in AUDIO_DRIVER_CHOICES.into_iter().chain(pipewire) {
                let key = eg_key(ui, ("settings-driver", label), Vec2::new(128.0, 28.0), label,
                    self.backend == choice, EgKeyStyle::Toggle)
                    .help(label, help);
                self.settings_anchor(ui, label, key.rect);
                if key.clicked() {
                    backend = Some(choice);
                }
            }
        });
        self.settings_anchor(ui, "driver", driver.response.rect);
        if self.alsa_takes_a_card() {
            ui.label(
                egui::RichText::new(ALSA_SILENCES_OTHERS)
                    .font(eg_mono(9.5))
                    .color(EG_ASH),
            );
        }
        if recording {
            ui.label(
                egui::RichText::new("finish the take to change audio settings.")
                    .font(eg_mono(9.5))
                    .color(EG_AMBER),
            );
        }
        if let Some(backend) = backend {
            self.set_backend(backend);
        }
        self.audio_route_controls(ui);
        if let Some(driver) = self.current_audio_driver()
            && let Some(reason) = driver.fallback_reason()
        {
            ui.colored_label(
                EG_AMBER,
                format!(
                    "{} unavailable. Using {}. {reason}",
                    backend_key(self.backend).to_uppercase(),
                    driver.info().backend
                ),
            );
        }
        ui.add_space(8.0);
        eg_group_row(ui, "sample rate", None);
        ui.add_space(4.0);
        let jack = self.backend == Backend::Jack;
        let mut rate_choice = None;
        let row = ui.horizontal(|ui| {
            let current = self.settings.preferred_sample_rate;
            if eg_key(ui, "settings-rate-auto", Vec2::new(64.0, 28.0), "AUTO", current.is_none(), EgKeyStyle::Toggle)
                .help("AUTO RATE", "follow the sound server's rate, so nothing is resampled.")
                .clicked()
            {
                rate_choice = Some(None);
            }
            ui.add_enabled_ui(!jack, |ui| {
                for rate in SETTINGS_SAMPLE_RATES {
                    let label = rate.to_string();
                    let help = if jack {
                        "jack sets the rate.".to_string()
                    } else {
                        format!("open the audio device at {rate} Hz. if the device or server runs at another rate, the status line says so.")
                    };
                    if eg_key(ui, ("settings-rate", rate), Vec2::new(64.0, 28.0), &label,
                        current == Some(rate), EgKeyStyle::Toggle)
                        .help("SAMPLE RATE", &help)
                        .on_disabled_hover_text(&help)
                        .clicked()
                    {
                        rate_choice = Some(Some(rate));
                    }
                }
            });
        });
        self.settings_anchor(ui, "sample rate", row.response.rect);
        if jack {
            help_at(ui, row.response.rect, "SAMPLE RATE", "jack sets the rate.");
        }
        if let Some(rate) = rate_choice {
            self.set_preferred_sample_rate(rate);
        }
        ui.add_space(8.0);
        eg_group_row(ui, "buffer", None);
        ui.add_space(4.0);
        let mut frames = self.buffer_frames;
        let (buffer, restart, picked) = ui
            .horizontal(|ui| {
                let buffer = self.audio_buffer_picker(ui, "settings_buffer_frames", &mut frames);
                let restart = eg_key(
                    ui,
                    "settings-restart-audio",
                    Vec2::new(132.0, 28.0),
                    "RESTART AUDIO",
                    self.audio_health.engine_failed,
                    EgKeyStyle::Toggle,
                )
                .help(
                    "RESTART AUDIO",
                    "close and reopen the audio device. your project is unchanged.",
                );
                if restart.clicked() {
                    self.restart_audio();
                }
                (buffer.rect, restart.rect, buffer.changed())
            })
            .inner;
        self.settings_anchor(ui, "buffer size", buffer);
        self.settings_anchor(ui, "restart audio", restart);
        if picked {
            self.set_buffer_frames(frames);
        }
        ui.add_space(8.0);
        eg_group_row(ui, "status", None);
        ui.add_space(4.0);
        let (line, warning) = self.audio_status_line();
        let color = if warning { EG_AMBER } else { EG_EMBER };
        let width = (ui.available_width().max(200.0) - 20.0).max(120.0);
        // Keep the provenance and XRUN counters visible even on narrow panels.
        let job = egui::text::LayoutJob::simple(line, eg_mono(10.0), color, width);
        let galley = ui.painter().layout_job(job);
        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(width + 20.0, (galley.size().y + 8.0).max(26.0)),
            Sense::hover(),
        );
        let painter = ui.painter_at(rect);
        eg_lcd_backdrop(&painter, rect);
        painter.galley(rect.left_top() + Vec2::new(10.0, 4.0), galley, color);
        eg_scanlines(&painter, rect);
        response.help("STREAM STATUS", "predicted output is the backend's callback-to-output estimate. callback, backend and set buffer values are block durations, not latency measurements. LAST marks a stalled stream. none measures round-trip delay. XRUN reports come from the backend; GAPS counts inferred missed callbacks. OWN PROCESS means that a crash of the audio engine cannot close rusty.");
        self.settings_anchor(ui, "stream status", rect);
        ui.add_space(8.0);
        self.settings_input_calibration(ui);
        ui.add_space(8.0);
        self.settings_media(ui);
    }

    fn settings_devices(&mut self, ui: &mut egui::Ui) {
        self.draw_hardware_inputs(ui, true);
        ui.add_space(10.0);
        eg_group_row(ui, "instruments", None);
        ui.add_space(4.0);
        let open = eg_key(ui, "settings-open-devices", Vec2::new(176.0, 28.0), "OPEN DEVICE WINDOW",
            self.show_devices, EgKeyStyle::Toggle)
            .help("DEVICE WINDOW", "open the instrument editors: soundfont rack, LNF-1 piano and the built-in instruments.");
        self.settings_anchor(ui, "open device window", open.rect);
        if open.clicked() {
            if self.device_tab == DeviceTab::Hardware {
                self.device_tab = DeviceTab::Instrument;
            }
            self.show_devices = true;
        }
    }

    fn settings_plugins(&mut self, ui: &mut egui::Ui) {
        let mut counts = BTreeMap::<&str, usize>::new();
        for path in self.visible_plugin_paths() {
            *counts
                .entry(plugin_format(path).unwrap_or("other"))
                .or_default() += 1;
        }
        let formats = counts
            .iter()
            .map(|(format, count)| format!("{count} {format}"))
            .collect::<Vec<_>>();
        let hidden = self
            .plugin_catalog
            .paths()
            .len()
            .saturating_sub(self.visible_plugin_paths().count());
        let (scan, add) = ui.horizontal(|ui| {
            let scan = eg_key(ui, "settings-scan", Vec2::new(104.0, 28.0), "SCAN NOW", false, EgKeyStyle::Toggle)
                .help("SCAN NOW", "look again in every folder below for clap, vst3, vst2 and lv2 plug-ins.");
            if scan.clicked() {
                self.refresh_library();
                self.status = format!("{} plug-ins found", self.plugin_catalog.paths().len());
            }
            let add = eg_key(ui, "settings-add-folder", Vec2::new(120.0, 28.0), "ADD FOLDER…", false, EgKeyStyle::Toggle)
                .help("ADD FOLDER", "add a folder of your own to the plug-in scan. rusty looks in it for every format.");
            if add.clicked() {
                self.choose_folder("choose a plug-in folder", Self::add_plugin_folder);
            }
            (scan.rect, add.rect)
        }).inner;
        self.settings_anchor(ui, "scan now", scan);
        self.settings_anchor(ui, "add folder", add);
        ui.add_space(4.0);
        let report = ui.label(egui::RichText::new(format!("FOUND {} PLUG-INS{}{}{}", self.visible_plugin_paths().count(),
            if formats.is_empty() { "" } else { ": " }, formats.join(", "),
            if hidden == 0 { String::new() } else { format!(" · {hidden} hidden in plug-ins > manager") }))
            .font(eg_mono(10.0)).color(EG_BONE))
            .help("SCAN REPORT", "what the last scan found, by format. hidden plug-ins stay usable by projects that already use them. lv2 bundles are listed but cannot be loaded yet.");
        self.settings_anchor(ui, "scan report", report.rect);
        ui.label(
            egui::RichText::new("lv2 bundles are listed but cannot be loaded yet.")
                .font(eg_mono(9.5))
                .color(EG_ASH),
        );
        ui.add_space(6.0);
        let folders = ui.scope(|ui| eg_group_row(ui, "folders searched", None));
        self.settings_anchor(ui, "folders searched", folders.response.rect);
        let mut remove = None;
        let mut first_remove = None;
        for root in plugin_scan_roots(&self.settings.plugin_folders) {
            let found = self
                .visible_plugin_paths()
                .filter(|path| path.starts_with(&root.path))
                .count();
            let exists = root.path.is_dir();
            ui.horizontal(|ui| {
                let color = if root.user {
                    EG_BONE
                } else if exists {
                    EG_ASH
                } else {
                    EG_SMOKE
                };
                let tag = if root.user { "USER" } else { "BUILT-IN" };
                ui.label(
                    egui::RichText::new(format!("{tag:<8} {}", root.path.display()))
                        .font(eg_mono(10.0))
                        .color(color),
                )
                .help(
                    "FOLDER",
                    if exists {
                        format!("{found} plug-ins found here.")
                    } else {
                        "this folder does not exist on this computer.".to_string()
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if root.user {
                        let button = ui.small_button("×").help(
                            "REMOVE FOLDER",
                            "stop scanning this folder. nothing on disk is deleted.",
                        );
                        first_remove.get_or_insert(button.rect);
                        if button.clicked() {
                            remove = Some(root.path.clone());
                        }
                    }
                    ui.label(
                        egui::RichText::new(if exists {
                            found.to_string()
                        } else {
                            "—".into()
                        })
                        .font(eg_mono(10.0))
                        .color(EG_ASH),
                    );
                });
            });
        }
        self.settings_anchor(
            ui,
            "remove folder",
            first_remove.unwrap_or(folders.response.rect),
        );
        if let Some(folder) = remove {
            self.remove_plugin_folder(&folder);
        }
    }

    /// Pin the Library to a window edge. Applies on the next frame, no
    /// restart; an app preference, so not undoable.
    pub(super) fn set_library_side(&mut self, side: LibrarySide) {
        if self.settings.library_side == side {
            return;
        }
        self.settings.library_side = side;
        if let Err(error) = self
            .settings
            .save("library-side", &format!("{}\n", side.key()))
        {
            self.error = Some(format!("could not save the library location: {error}"));
        }
    }

    /// Save and apply the TOUCH/LATCH choice (an app preference, not project
    /// state, so it is not undoable).
    fn set_automation_record_mode(&mut self, mode: AutomationRecordMode) {
        if self.settings.automation_record_mode != mode {
            self.settings.automation_record_mode = mode;
            let text = match mode {
                AutomationRecordMode::Touch => "touch",
                AutomationRecordMode::Latch => "latch",
            };
            if let Err(error) = self
                .settings
                .save("automation-record-mode", &format!("{text}\n"))
            {
                self.error = Some(format!(
                    "could not save the automation record mode: {error}"
                ));
            }
        }
        self.automation_record_mode = mode;
    }

    fn settings_arrangement(&mut self, ui: &mut egui::Ui) {
        eg_group_row(ui, "library menu location", None);
        ui.add_space(4.0);
        let location = ui.horizontal(|ui| {
            for (side, label, help) in LIBRARY_SIDE_CHOICES {
                if eg_key(
                    ui,
                    ("settings-library-side", label),
                    Vec2::new(96.0, 28.0),
                    label,
                    self.settings.library_side == side,
                    EgKeyStyle::Toggle,
                )
                .help("LIBRARY MENU LOCATION", help)
                .clicked()
                {
                    self.set_library_side(side);
                }
            }
        });
        self.settings_anchor(ui, "library menu location", location.response.rect);
        ui.add_space(8.0);
        eg_group_row(ui, "automation record mode", None);
        ui.add_space(4.0);
        let mode = ui.horizontal(|ui| {
            for (record_mode, label, help) in AUTOMATION_RECORD_MODE_CHOICES {
                if eg_key(
                    ui,
                    ("settings-automation-mode", label),
                    Vec2::new(96.0, 28.0),
                    label,
                    self.automation_record_mode == record_mode,
                    EgKeyStyle::Toggle,
                )
                .help("AUTOMATION RECORD MODE", help)
                .clicked()
                {
                    self.set_automation_record_mode(record_mode);
                }
            }
        });
        self.settings_anchor(ui, "automation record mode", mode.response.rect);
    }

    fn settings_general(&mut self, ui: &mut egui::Ui) {
        eg_group_row(ui, "hover help", None);
        ui.add_space(4.0);
        let hover = ui.horizontal(|ui| {
            for (mode, label, help) in HOVER_MODE_CHOICES {
                if eg_key(
                    ui,
                    ("settings-hover", label),
                    Vec2::new(96.0, 28.0),
                    label,
                    self.hover_help.mode == mode,
                    EgKeyStyle::Toggle,
                )
                .help("HOVER HELP", help)
                .clicked()
                {
                    self.hover_help.set_mode(mode);
                }
            }
        });
        self.settings_anchor(ui, "hover help", hover.response.rect);
        ui.add_space(8.0);
        eg_group_row(ui, "autosave keep", None);
        ui.add_space(4.0);
        let autosave = ui.horizontal(|ui| {
            for keep in AUTOSAVE_KEEP_CHOICES {
                if eg_key(ui, ("settings-autosave", keep), Vec2::new(48.0, 28.0), &keep.to_string(),
                    self.settings.autosave_keep == keep, EgKeyStyle::Toggle)
                    .help("AUTOSAVE KEEP", format!("keep the newest {keep} autosaves of each project; older ones are deleted. file > recover lists them."))
                    .clicked()
                {
                    self.set_autosave_keep(keep);
                }
            }
        });
        self.settings_anchor(ui, "autosave keep", autosave.response.rect);
        ui.add_space(8.0);
        self.settings_delete_warnings(ui);
        ui.add_space(8.0);
        self.settings_scale_tint(ui);
        ui.add_space(8.0);
        eg_group_row(ui, "default template", None);
        ui.add_space(4.0);
        if !self.settings.templates_loaded {
            self.templates.refresh();
            self.settings.templates_loaded = true;
        }
        let choices: Vec<(String, String)> = std::iter::once((String::new(), "blank".to_string()))
            .chain(
                self.templates
                    .entries()
                    .iter()
                    .map(|t| (t.slug.clone(), t.name.clone())),
            )
            .collect();
        let template_row = ui.horizontal_wrapped(|ui| {
            for (slug, name) in &choices {
                if eg_key(ui, ("settings-template", slug.as_str()), Vec2::new(110.0, 28.0), name,
                    self.settings.default_template == *slug, EgKeyStyle::Toggle)
                    .help("DEFAULT TEMPLATE", "The project a fresh launch opens. Blank starts empty; a template starts from your saved setup. File > new project always starts empty. Command-line projects always win.")
                    .clicked()
                {
                    self.set_default_template(slug);
                }
            }
        });
        self.settings_anchor(ui, "default template", template_row.response.rect);
    }
}

#[cfg(test)]
#[path = "studio_settings_tests.rs"]
mod settings_tests;
