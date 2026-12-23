// SPDX-License-Identifier: GPL-3.0-or-later
// Small loading window. Rusty opens as a 420 x 140 undecorated rectangle and
// only grows into the main window once every startup stage has really
// finished: fonts on screen, audio engine delivering buffers, library and
// plug-in folders indexed, project decoded, SoundFonts parsed. Slow stages run
// on worker threads; the UI thread only polls their channels, so the window
// keeps painting. Every stage has a timeout and a failure path with RETRY and
// CONTINUE. There are no fake timers: the bar moves only when work completes.

use std::sync::atomic::AtomicUsize;

const BOOT_WINDOW_SIZE: Vec2 = Vec2::new(420.0, 140.0);
const MAIN_WINDOW_SIZE: Vec2 = Vec2::new(1540.0, 940.0);
const MAIN_WINDOW_MIN: Vec2 = Vec2::new(980.0, 640.0);
/// The loading window stays up at least this long, so it reads as a
/// loading screen rather than a flicker before the DAW opens.
const BOOT_MIN_VISIBLE: Duration = Duration::from_millis(1500);
/// SoundFonts larger than this are not preloaded as the default bank; they
/// still load on first use, so a huge bank never holds up every launch.
const BOOT_PRELOAD_SOUNDFONT_LIMIT: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BootStage {
    Fonts,
    AudioEngine,
    Library,
    PluginScan,
    Project,
    SoundFonts,
    Ready,
}

impl BootStage {
    const ALL: [BootStage; 7] = [
        BootStage::Fonts,
        BootStage::AudioEngine,
        BootStage::Library,
        BootStage::PluginScan,
        BootStage::Project,
        BootStage::SoundFonts,
        BootStage::Ready,
    ];

    fn index(self) -> usize {
        self as usize
    }

    fn label(self) -> &'static str {
        match self {
            BootStage::Fonts => "FONTS",
            BootStage::AudioEngine => "AUDIO ENGINE",
            BootStage::Library => "LIBRARY",
            BootStage::PluginScan => "PLUG-IN SCAN",
            BootStage::Project => "PROJECT",
            BootStage::SoundFonts => "SOUNDFONTS",
            BootStage::Ready => "READY",
        }
    }

    /// Longest a stage may run before the window offers RETRY / CONTINUE.
    fn timeout(self) -> Duration {
        Duration::from_secs(match self {
            BootStage::Fonts => 10,
            BootStage::AudioEngine => 12,
            BootStage::Library | BootStage::PluginScan => 20,
            BootStage::Project => 180,
            BootStage::SoundFonts => 90,
            BootStage::Ready => 5,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
enum StageState {
    Pending,
    Running { since: Instant, fraction: f32 },
    Done,
    /// Failed, then the user chose CONTINUE.
    Skipped,
    Failed(String),
}

/// Startup stage state machine. Pure: no threads, no egui, so it is tested
/// directly. The displayed progress never moves backwards, even on RETRY.
#[derive(Debug)]
struct BootSequence {
    states: Vec<StageState>,
    shown: f32,
}

impl BootSequence {
    fn new() -> Self {
        Self {
            states: vec![StageState::Pending; BootStage::ALL.len()],
            shown: 0.0,
        }
    }

    fn state(&self, stage: BootStage) -> &StageState {
        &self.states[stage.index()]
    }

    fn is_pending(&self, stage: BootStage) -> bool {
        matches!(self.state(stage), StageState::Pending)
    }

    fn is_running(&self, stage: BootStage) -> bool {
        matches!(self.state(stage), StageState::Running { .. })
    }

    /// Done, or failed and continued past.
    fn resolved(&self, stage: BootStage) -> bool {
        matches!(self.state(stage), StageState::Done | StageState::Skipped)
    }

    fn start(&mut self, stage: BootStage, now: Instant) {
        if self.is_pending(stage) {
            self.states[stage.index()] = StageState::Running {
                since: now,
                fraction: 0.0,
            };
        }
    }

    /// Report partial progress (0..1) of a running stage. Never decreases.
    fn advance(&mut self, stage: BootStage, value: f32) {
        if let StageState::Running { fraction, .. } = &mut self.states[stage.index()] {
            *fraction = fraction.max(value.clamp(0.0, 1.0));
        }
    }

    /// Mark a stage done. READY only completes once every other stage has.
    fn finish(&mut self, stage: BootStage) {
        if stage == BootStage::Ready && !self.work_resolved() {
            return;
        }
        if matches!(
            self.state(stage),
            StageState::Pending | StageState::Running { .. }
        ) {
            self.states[stage.index()] = StageState::Done;
        }
    }

    fn fail(&mut self, stage: BootStage, message: impl Into<String>) {
        if matches!(
            self.state(stage),
            StageState::Pending | StageState::Running { .. }
        ) {
            self.states[stage.index()] = StageState::Failed(message.into());
        }
    }

    /// Fail every running stage that has outlived its timeout.
    fn expire(&mut self, now: Instant) {
        for stage in BootStage::ALL {
            if let StageState::Running { since, .. } = self.state(stage)
                && now.saturating_duration_since(*since) > stage.timeout()
            {
                let message = format!(
                    "{} did not finish within {} s.",
                    stage.label(),
                    stage.timeout().as_secs()
                );
                self.fail(stage, message);
            }
        }
    }

    /// The first failure, in stage order.
    fn failure(&self) -> Option<(BootStage, &str)> {
        BootStage::ALL
            .into_iter()
            .find_map(|stage| match self.state(stage) {
                StageState::Failed(message) => Some((stage, message.as_str())),
                _ => None,
            })
    }

    /// RETRY: the first failed stage becomes pending again.
    fn retry(&mut self) -> Option<BootStage> {
        let (stage, _) = self.failure()?;
        self.states[stage.index()] = StageState::Pending;
        Some(stage)
    }

    /// CONTINUE: accept the first failure and go on without that stage.
    fn skip(&mut self) -> Option<(BootStage, String)> {
        let (stage, message) = self.failure()?;
        let message = message.to_owned();
        self.states[stage.index()] = StageState::Skipped;
        Some((stage, message))
    }

    /// Every stage but READY is resolved.
    fn work_resolved(&self) -> bool {
        BootStage::ALL
            .into_iter()
            .filter(|stage| *stage != BootStage::Ready)
            .all(|stage| self.resolved(stage))
    }

    fn is_ready(&self) -> bool {
        self.state(BootStage::Ready) == &StageState::Done
    }

    /// The stage named on the window: the earliest one not yet resolved.
    fn current(&self) -> BootStage {
        BootStage::ALL
            .into_iter()
            .find(|stage| !self.resolved(*stage))
            .unwrap_or(BootStage::Ready)
    }

    /// Displayed progress 0..1. Monotonic, and 1.0 only when READY is done.
    fn progress(&mut self) -> f32 {
        let total = BootStage::ALL.len() as f32;
        let sum: f32 = self
            .states
            .iter()
            .map(|state| match state {
                StageState::Done | StageState::Skipped => 1.0,
                // A running stage never fills its whole segment by itself.
                StageState::Running { fraction, .. } => fraction * 0.9,
                StageState::Pending | StageState::Failed(_) => 0.0,
            })
            .sum();
        let target = if self.is_ready() {
            1.0
        } else {
            (sum / total).min(0.999)
        };
        self.shown = self.shown.max(target);
        self.shown
    }
}

fn boot_audio_rate(backend: Backend, preferred: Option<u32>, jack_rate: Option<u32>, desktop: impl FnOnce() -> u32) -> u32 {
    match backend {
        Backend::PipeWire => preferred.unwrap_or(48_000),
        Backend::Alsa => preferred.unwrap_or_else(desktop),
        Backend::Jack => jack_rate.unwrap_or_else(desktop),
        Backend::PulseAudio => desktop(),
    }
}

fn audio_open_failure_message(error: &str) -> String {
    let reason = error.strip_prefix("no supported audio output: ").unwrap_or(error);
    format!("no supported audio output opened: {reason}")
}

enum AudioBootMessage {
    Rate(u32),
    Driver(Result<Box<AudioDriver>, String>),
}

struct LoadedProject {
    path: PathBuf,
    project: Project,
    media: HashMap<PathBuf, PreparedAudio>,
    missing: Vec<crate::project_media::MissingMedia>,
    /// Why the file opened read-only (saved by a newer Rusty).
    read_only: Option<String>,
    /// Non-fatal repairs made while opening (dropped dead SAMPLER layers).
    warnings: Vec<String>,
}

/// Decoded-file counter shared with the project worker for the detail line.
#[derive(Default)]
struct BootCounter {
    done: AtomicUsize,
    total: AtomicUsize,
}

/// The loading window and the half-built Studio it prepares.
struct Boot {
    seq: BootSequence,
    studio: Box<Studio>,
    initial_project: Option<PathBuf>,
    /// Open the explicit example song instead of the ordinary empty project.
    initial_demo: bool,
    /// The owner chose SETTINGS on a failed audio stage.
    open_audio_settings_on_handoff: bool,
    details: Vec<String>,
    frames: u64,
    /// Sample rate chosen by the audio stage, once known.
    rate: Option<u32>,
    audio_rx: Option<mpsc::Receiver<AudioBootMessage>>,
    /// Bounded wait for the second output buffer once the first arrived.
    second_buffer_deadline: Option<Instant>,
    plugin_rx: Option<mpsc::Receiver<Vec<PathBuf>>>,
    soundfont_rx: Option<mpsc::Receiver<Vec<PathBuf>>>,
    soundfont_requested: Option<Vec<String>>,
    project_rx: Option<mpsc::Receiver<Result<LoadedProject, String>>>,
    project_counter: Arc<BootCounter>,
    /// Decoded project waiting for SoundFont discovery before install.
    project_waiting: Option<LoadedProject>,
    ready_painted: bool,
    /// When the loading window first painted.
    shown_at: Option<Instant>,
}

fn spawn_boot_worker<T: Send + 'static>(
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<mpsc::Receiver<T>, String> {
    let (sender, receiver) = mpsc::channel();
    std::thread::Builder::new()
        .name(format!("rusty-boot-{name}"))
        .spawn(move || {
            let _ = sender.send(work());
        })
        .map(|_| receiver)
        .map_err(|error| format!("could not start a worker thread: {error}"))
}

/// Poll a worker. `Err` means the worker died without answering.
fn poll_boot_worker<T>(slot: &mut Option<mpsc::Receiver<T>>) -> Result<Option<T>, String> {
    let Some(receiver) = slot.as_ref() else {
        return Ok(None);
    };
    match receiver.try_recv() {
        Ok(value) => {
            *slot = None;
            Ok(Some(value))
        }
        Err(TryRecvError::Empty) => Ok(None),
        Err(TryRecvError::Disconnected) => {
            *slot = None;
            Err("the worker stopped unexpectedly.".into())
        }
    }
}

impl Boot {
    fn new(
        cc: &eframe::CreationContext<'_>,
        initial_project: Option<PathBuf>,
        initial_demo: bool,
    ) -> Self {
        let studio = Box::new(Studio::new_deferred(cc));
        let mut boot = Self {
            seq: BootSequence::new(),
            studio,
            initial_project,
            initial_demo,
            open_audio_settings_on_handoff: false,
            details: vec![String::new(); BootStage::ALL.len()],
            frames: 0,
            rate: None,
            audio_rx: None,
            second_buffer_deadline: None,
            plugin_rx: None,
            soundfont_rx: None,
            soundfont_requested: None,
            project_rx: None,
            project_counter: Arc::default(),
            project_waiting: None,
            ready_painted: false,
            shown_at: None,
        };
        boot.seq.start(BootStage::Fonts, Instant::now());
        boot.details[BootStage::Fonts.index()] = "FAMILJEN · DOTO · RED HAT MONO".into();
        boot
    }

    fn launching_blank(&self) -> bool {
        self.initial_project.is_none()
            && !self.initial_demo
            && self.studio.settings.default_template.is_empty()
    }

    fn detail(&mut self, stage: BootStage, text: impl Into<String>) {
        self.details[stage.index()] = text.into();
    }

    /// Start pending stages whose inputs are ready and collect finished work.
    fn pump(&mut self, now: Instant) {
        self.pump_audio(now);
        self.pump_library(now);
        self.pump_plugins(now);
        self.pump_soundfont_discovery(now);
        self.pump_project(now);
        self.pump_soundfont_loads();
        if let StageState::Running { since, .. } = self.seq.state(BootStage::AudioEngine)
            && now.saturating_duration_since(*since) > BootStage::AudioEngine.timeout()
            && self.studio.parked_driver.is_some()
        {
            let callbacks = self.studio.parked_driver.as_ref().map_or(0, |parked| {
                parked.driver.telemetry().callbacks.load(Ordering::Relaxed)
            });
            self.seq.fail(
                BootStage::AudioEngine,
                if callbacks == 0 {
                    "the audio device opened but delivered no buffers. another app may hold it."
                } else {
                    "the audio output stopped after its first buffer. choose another output or retry in Settings → Audio."
                },
            );
        }
        self.seq.expire(now);
        if self.seq.work_resolved() {
            self.seq.start(BootStage::Ready, now);
            self.seq.finish(BootStage::Ready);
        }
    }

    fn pump_audio(&mut self, now: Instant) {
        let stage = BootStage::AudioEngine;
        if self.seq.is_pending(stage) {
            self.seq.start(stage, now);
            self.detail(stage, "NEGOTIATING SAMPLE RATE");
            let mut config = self.studio.driver_config();
            let preferred_rate = self.studio.settings.preferred_sample_rate;
            let (sender, receiver) = mpsc::channel();
            let spawned = std::thread::Builder::new()
                .name("rusty-boot-audio".into())
                .spawn(move || {
                    let jack_rate = (config.backend_preference == Backend::Jack)
                        .then(daw_engine::driver::jack_sample_rate)
                        .flatten();
                    let rate = boot_audio_rate(config.backend_preference, preferred_rate, jack_rate, Studio::negotiate_sample_rate);
                    config.sample_rate = rate;
                    let _ = sender.send(AudioBootMessage::Rate(rate));
                    let mut builder = GraphBuilder::new(rate);
                    builder.add_node(NodeSpec::master(MASTER_ID));
                    let driver = builder
                        .build()
                        .map_err(|_| "could not build the silent output graph.".to_string())
                        .and_then(|graph| {
                            AudioDriver::start(graph, &config)
                                .map(Box::new)
                                .map_err(|e| e.to_string())
                        });
                    let _ = sender.send(AudioBootMessage::Driver(driver));
                });
            match spawned {
                Ok(_) => self.audio_rx = Some(receiver),
                Err(error) => self.seq.fail(stage, format!("audio worker: {error}")),
            }
            return;
        }
        if !self.seq.is_running(stage) {
            return;
        }
        let mut messages = Vec::new();
        let mut disconnected = false;
        if let Some(receiver) = self.audio_rx.as_ref() {
            loop {
                match receiver.try_recv() {
                    Ok(message) => messages.push(message),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        for message in messages {
            match message {
                AudioBootMessage::Rate(rate) => {
                    if self.studio.backend != Backend::Alsa || self.studio.settings.preferred_sample_rate.is_none() {
                        self.studio.audio_health.server_rate = Some(rate);
                    }
                    self.accept_rate(rate);
                }
                AudioBootMessage::Driver(Ok(driver)) => {
                    let text = format!(
                        "{} · {} KHZ · WAITING FOR BUFFERS",
                        driver.info().backend.to_uppercase(),
                        self.studio.sample_rate / 1000
                    );
                    self.detail(stage, text);
                    let callbacks_at_park = driver.telemetry().callbacks.load(Ordering::Relaxed);
                    self.studio.parked_driver = Some(ParkedDriver {
                        driver: *driver,
                        parked_at: Instant::now(),
                        callbacks_at_park,
                        buffer_frames: self.studio.buffer_frames,
                    });
                    self.studio.output_warm_attempted = true;
                    self.seq.advance(stage, 0.6);
                }
                AudioBootMessage::Driver(Err(error)) => {
                    // Keep the failed stage explicit while retaining the
                    // backend's actionable reason in the compact panel.
                    self.seq.fail(stage, audio_open_failure_message(&error));
                }
            }
        }
        if disconnected {
            self.audio_rx = None;
            if self.studio.parked_driver.is_none() && self.seq.is_running(stage) {
                self.seq
                    .fail(stage, "the audio worker stopped before opening the output.");
            }
        }
        // Ready means the device is really pulling buffers, so the first Play
        // is fast and the meters move. One callback alone can be followed by
        // silence, so wait briefly for a second one before calling it ready.
        let callbacks = self.studio.parked_driver.as_ref().map_or(0, |parked| {
            parked.driver.telemetry().callbacks.load(Ordering::Relaxed)
        });
        if callbacks == 0 {
            // A replaced stream starts its own bounded wait.
            self.second_buffer_deadline = None;
        }
        if callbacks == 1 && self.seq.is_running(stage) {
            let deadline = *self
                .second_buffer_deadline
                .get_or_insert_with(|| now + Duration::from_secs(2));
            if now >= deadline {
                self.seq.fail(
                    stage,
                    "the audio output stopped after its first buffer. choose another output or retry in Settings → Audio.",
                );
            }
        }
        if callbacks > 1
            && self.seq.is_running(stage)
            && let Some(parked) = self.studio.parked_driver.as_ref()
        {
            let info = parked.driver.info();
            let text = format!(
                "{} · {} KHZ · {}",
                info.backend.to_uppercase(),
                info.sample_rate / 1000,
                if parked.driver.fallback_reason().is_some() {
                    "FALLBACK"
                } else if info.backend == "Jack" && info.jack_route.is_none() {
                    "OUTPUT UNKNOWN"
                } else {
                    "CALLBACKS RUNNING"
                },
            );
            self.detail(stage, text);
            self.seq.finish(stage);
        }
    }

    fn accept_rate(&mut self, rate: u32) {
        if rate != self.studio.sample_rate {
            self.studio.sample_rate = rate;
            self.studio.media.clear();
        }
        self.rate = Some(rate);
        self.seq.advance(BootStage::AudioEngine, 0.3);
        self.detail(
            BootStage::AudioEngine,
            format!("{} KHZ · OPENING OUTPUT", rate / 1000),
        );
    }

    /// The cached index arrives at once; the walk of the folders carries on
    /// behind the finished loading window.
    fn pump_library(&mut self, now: Instant) {
        let stage = BootStage::Library;
        if self.seq.is_pending(stage) {
            self.seq.start(stage, now);
            self.detail(stage, "LOADING THE LIBRARY INDEX");
            self.studio.rescan_library();
            if self.studio.library.workers.is_none() {
                self.seq.fail(stage, "library index did not start");
            } else if self.launching_blank() {
                self.detail(stage, "INDEXING IN THE BACKGROUND");
                self.seq.finish(stage);
                self.mark_browser_ready();
            }
            return;
        }
        if self.seq.resolved(stage) {
            return;
        }
        self.studio.pump_library_index();
        let died = self.studio.library.workers.as_ref().is_some_and(|w| w.scanner.is_finished());
        if died && self.studio.library.index_revision == 0 {
            self.seq.fail(stage, "library index stopped");
            return;
        }
        if self.studio.library.index_revision > 0 {
            let detail = if self.studio.library_indexing() {
                "INDEXING IN THE BACKGROUND".to_string()
            } else {
                format!("{} SAMPLES", self.studio.library.samples_indexed)
            };
            self.detail(stage, detail);
            self.seq.finish(stage);
            self.mark_browser_ready();
        }
    }

    fn pump_plugins(&mut self, now: Instant) {
        let stage = BootStage::PluginScan;
        if self.seq.is_pending(stage) {
            self.seq.start(stage, now);
            self.detail(stage, "CLAP · VST3 · LV2 FOLDERS");
            let roots = plugin_scan_roots(&self.studio.settings.plugin_folders);
            match spawn_boot_worker("plugins", move || scan_plugin_roots(&roots)) {
                Ok(receiver) if self.launching_blank() => {
                    self.studio.boot_plugin_catalog = Some(BootCatalogJob { started: now, receiver });
                    self.detail(stage, "INDEXING IN THE BACKGROUND");
                    self.seq.finish(stage);
                    self.mark_browser_ready();
                }
                Ok(receiver) => self.plugin_rx = Some(receiver),
                Err(error) if self.launching_blank() => {
                    self.studio.error = Some(format!("plug-in catalog did not start: {error}"));
                    self.seq.finish(stage);
                    self.mark_browser_ready();
                }
                Err(error) => self.seq.fail(stage, error),
            }
            return;
        }
        if self.seq.resolved(stage) {
            return;
        }
        match poll_boot_worker(&mut self.plugin_rx) {
            Ok(Some(paths)) => {
                self.detail(stage, format!("{} BUNDLES", paths.len()));
                self.studio.install_plugin_scan(paths);
                self.seq.finish(stage);
                self.mark_browser_ready();
            }
            Ok(None) => {}
            Err(error) => self.seq.fail(stage, format!("plug-in scan: {error}")),
        }
    }

    /// The Library panel skips its own scan once both indexes are in.
    fn mark_browser_ready(&mut self) {
        if self.seq.resolved(BootStage::Library) && self.seq.resolved(BootStage::PluginScan) {
            self.studio.browser_ready = true;
        }
    }

    fn pump_soundfont_discovery(&mut self, now: Instant) {
        let stage = BootStage::SoundFonts;
        if self.seq.is_pending(stage) {
            self.seq.start(stage, now);
            self.soundfont_requested = None;
            if self.studio.soundfont_ready {
                return;
            }
            self.detail(stage, "FINDING .SF2 BANKS");
            match spawn_boot_worker("soundfonts", Studio::find_soundfont_banks) {
                Ok(receiver) if self.launching_blank() => {
                    self.studio.boot_soundfont_catalog = Some(BootCatalogJob { started: now, receiver });
                    self.detail(stage, "FINDING BANKS IN THE BACKGROUND");
                    self.seq.finish(stage);
                }
                Ok(receiver) => self.soundfont_rx = Some(receiver),
                Err(error) if self.launching_blank() => {
                    self.studio.soundfont_error = Some(error);
                    self.seq.finish(stage);
                }
                Err(error) => self.seq.fail(stage, error),
            }
            return;
        }
        if self.seq.resolved(stage) {
            return;
        }
        match poll_boot_worker(&mut self.soundfont_rx) {
            Ok(Some(banks)) => {
                self.detail(stage, format!("{} BANKS FOUND", banks.len()));
                self.studio.install_soundfont_banks(banks);
                self.seq.advance(stage, 0.3);
            }
            Ok(None) => {}
            Err(error) => self.seq.fail(stage, format!("soundfont search: {error}")),
        }
    }

    fn pump_project(&mut self, now: Instant) {
        let stage = BootStage::Project;
        let rate_known = self.rate.is_some() || self.seq.resolved(BootStage::AudioEngine);
        if self.seq.is_pending(stage) && rate_known {
            self.seq.start(stage, now);
            let Some(path) = self.initial_project.clone() else {
                self.detail(
                    stage,
                    if self.initial_demo { "DEMO SONG" } else { "NEW PROJECT" },
                );
                self.seq.finish(stage);
                return;
            };
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_uppercase())
                .unwrap_or_default();
            self.detail(stage, name);
            let rate = self.studio.sample_rate;
            let streaming = self.studio.settings.media_streaming;
            let counter = Arc::new(BootCounter::default());
            self.project_counter = Arc::clone(&counter);
            let work = move || load_project_for_boot(path, rate, streaming, &counter);
            match spawn_boot_worker("project", work) {
                Ok(receiver) => self.project_rx = Some(receiver),
                Err(error) => self.seq.fail(stage, error),
            }
            return;
        }
        if !self.seq.is_running(stage) {
            return;
        }
        let total = self.project_counter.total.load(Ordering::Relaxed);
        if total > 0 {
            let done = self.project_counter.done.load(Ordering::Relaxed);
            self.seq.advance(stage, done as f32 / total as f32 * 0.9);
            self.detail(stage, format!("DECODING AUDIO {done}/{total}"));
        }
        match poll_boot_worker(&mut self.project_rx) {
            Ok(Some(Ok(loaded))) => self.project_waiting = Some(loaded),
            Ok(Some(Err(error))) => self.seq.fail(stage, error),
            Ok(None) => {}
            Err(error) => self.seq.fail(stage, format!("project loader: {error}")),
        }
        // Install once the SoundFont list is known, so the project's banks
        // resolve against real files instead of reporting them missing.
        if self.studio.soundfont_ready
            && let Some(loaded) = self.project_waiting.take()
        {
            let name = loaded
                .path
                .file_name()
                .map(|n| n.to_string_lossy().to_uppercase())
                .unwrap_or_default();
            let missing = loaded.missing.len();
            if !self.studio.install_project(
                loaded.path,
                loaded.project,
                loaded.media,
                loaded.missing,
            ) {
                let error = self
                    .studio
                    .error
                    .take()
                    .unwrap_or_else(|| "could not open the project".into());
                self.seq.fail(stage, error);
                return;
            }
            if let Some(reason) = loaded.read_only {
                let mut shown = reason.clone();
                for warning in &loaded.warnings {
                    shown.push(' ');
                    shown.push_str(warning);
                }
                self.studio.error = Some(shown);
                self.studio.read_only = Some(reason);
            } else if !loaded.warnings.is_empty() {
                self.studio.error = Some(loaded.warnings.join(" "));
            }
            self.detail(
                stage,
                if missing == 0 {
                    name
                } else {
                    format!("{name} · {missing} FILE(S) MISSING")
                },
            );
            self.seq.finish(stage);
        }
    }

    fn pump_soundfont_loads(&mut self) {
        let stage = BootStage::SoundFonts;
        if !self.seq.is_running(stage)
            || !self.studio.soundfont_ready
            || !self.seq.resolved(BootStage::Project)
        {
            return;
        }
        if self.soundfont_requested.is_none() {
            // Project banks gate handoff. On a blank launch the optional
            // default bank loads on demand when an instrument uses it.
            let mut banks = self.studio.project_soundfont_banks().into_iter().collect::<Vec<_>>();
            if !self.launching_blank() && let Some(default) = self.studio.default_bank_name()
                && self.studio.soundfont_path(&default).is_some_and(|path| {
                    fs::metadata(path).is_ok_and(|m| m.len() <= BOOT_PRELOAD_SOUNDFONT_LIMIT)
                })
            {
                banks.push(default);
            }
            banks.sort();
            banks.dedup();
            banks.retain(|bank| self.studio.soundfont_path(bank).is_some());
            for bank in &banks {
                self.studio.ensure_soundfont_loaded(bank);
            }
            self.soundfont_requested = Some(banks);
        }
        self.studio.poll_soundfont_loads();
        let requested = self.soundfont_requested.as_deref().unwrap_or_default();
        let loaded = requested
            .iter()
            .filter(|bank| self.studio.soundfonts.contains_key(*bank))
            .count();
        if !requested.is_empty() {
            self.seq
                .advance(stage, 0.3 + 0.7 * loaded as f32 / requested.len() as f32);
        }
        if !self.studio.soundfont_loads.is_empty() {
            let text = format!("PARSING {}/{} BANKS", loaded, requested.len());
            self.detail(stage, text);
            return;
        }
        let failed = requested
            .iter()
            .filter(|bank| !self.studio.soundfonts.contains_key(*bank))
            .cloned()
            .collect::<Vec<_>>();
        if failed.is_empty() {
            let text = if requested.is_empty() {
                format!("{} BANKS · NONE NEEDED YET", self.studio.soundfont_banks.len())
            } else {
                format!("{loaded} BANK(S) READY")
            };
            self.detail(stage, text);
            self.seq.finish(stage);
        } else {
            let reason = self
                .studio
                .soundfont_error
                .clone()
                .unwrap_or_else(|| "the file could not be parsed".into());
            self.seq
                .fail(stage, format!("Could not load {}: {reason}", failed.join(", ")));
        }
    }

    /// CONTINUE past a failed stage: leave the Studio usable without it.
    fn continue_without(&mut self, stage: BootStage, message: String) {
        match stage {
            BootStage::AudioEngine => {
                self.audio_rx = None;
                // Never retry a stuck device open on the UI thread later.
                self.studio.output_warm_attempted = true;
                self.studio.parked_driver = None;
                self.studio.error = Some(format!(
                    "{} rusty started without audio output; press play to try the device again.",
                    sentence(&message)
                ));
            }
            BootStage::Library => self.mark_browser_ready(),
            BootStage::PluginScan => {
                self.plugin_rx = None;
                self.mark_browser_ready();
            }
            BootStage::Project => {
                self.project_rx = None;
                self.project_waiting = None;
                self.studio.error = Some(format!(
                    "{} the empty project is open instead.",
                    sentence(&message)
                ));
            }
            BootStage::SoundFonts => {
                self.soundfont_rx = None;
                if !self.studio.soundfont_ready {
                    self.studio.install_soundfont_banks(Vec::new());
                }
            }
            BootStage::Fonts | BootStage::Ready => {}
        }
        if matches!(stage, BootStage::Library | BootStage::PluginScan) {
            // Lists stay empty; the Library's rescan key tries again.
            if self.seq.resolved(BootStage::Library) && self.seq.resolved(BootStage::PluginScan) {
                self.studio.browser_ready = true;
            }
        }
    }

    fn retry(&mut self) {
        let Some(stage) = self.seq.retry() else {
            return;
        };
        match stage {
            BootStage::AudioEngine => {
                self.audio_rx = None;
                self.studio.parked_driver = None;
            }
            BootStage::Library => {}
            BootStage::PluginScan => self.plugin_rx = None,
            BootStage::Project => {
                self.project_rx = None;
                self.project_waiting = None;
            }
            BootStage::SoundFonts => {
                self.soundfont_rx = None;
                // Drop half-finished loads so the banks are parsed again.
                self.studio.soundfont_loads.clear();
            }
            BootStage::Fonts | BootStage::Ready => {}
        }
    }

    /// Paint the loading window. Returns true once the app may open.
    fn ui(&mut self, ctx: &egui::Context) -> bool {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum BootAction {
            Retry,
            Continue,
            Settings,
        }
        let now = Instant::now();
        let shown_at = *self.shown_at.get_or_insert(now);
        if self.frames >= 1 {
            // Fonts were handed to egui at creation and are on screen by now.
            self.seq.finish(BootStage::Fonts);
        }
        self.pump(now);
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let progress = self.seq.progress();
        let failure = self
            .seq
            .failure()
            .map(|(stage, message)| (stage, message.to_owned()));
        let current = failure.as_ref().map_or(self.seq.current(), |(s, _)| *s);
        let mut action = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(EG_VOID))
            .show(ctx, |ui| {
                // No drag-to-move: the loading window stays put until the
                // DAW replaces it.
                let rect = ui.max_rect();
                let painter = ui.painter().clone();
                paint_boot_window(
                    &painter,
                    rect,
                    &BootView {
                        progress,
                        stage: current,
                        detail: &self.details[current.index()],
                        failure: failure.as_ref().map(|(_, m)| m.as_str()),
                        resolved: BootStage::ALL.map(|s| self.seq.resolved(s)),
                    },
                );
                if failure.is_some() {
                    let key = Vec2::new(92.0, 24.0);
                    let right = rect.right() - 16.0;
                    let y = rect.bottom() - 16.0 - key.y;
                    let continue_rect =
                        Rect::from_min_size(Pos2::new(right - key.x, y), key);
                    let retry_rect = continue_rect.translate(Vec2::new(-key.x - 8.0, 0.0));
                    let retry = ui
                        .put(retry_rect, |ui: &mut egui::Ui| {
                            eg_key(ui, "boot_retry", key, "RETRY", true, EgKeyStyle::Toggle)
                        })
                        .on_hover_text("run this startup step again.");
                    let skip = ui
                        .put(continue_rect, |ui: &mut egui::Ui| {
                            eg_key(ui, "boot_continue", key, "CONTINUE", false, EgKeyStyle::Toggle)
                        })
                        .on_hover_text("open rusty without this step; you can fix it later.");
                    // A device that will not open gets a direct way to its
                    // settings instead of only retry or an endless wait.
                    if failure.as_ref().is_some_and(|(stage, _)| *stage == BootStage::AudioEngine) {
                        let settings_rect =
                            retry_rect.translate(Vec2::new(-key.x - 8.0, 0.0));
                        let settings = ui
                            .put(settings_rect, |ui: &mut egui::Ui| {
                                eg_key(ui, "boot_settings", key, "SETTINGS", false,
                                    EgKeyStyle::Toggle)
                            })
                            .on_hover_text("open rusty with audio settings, without waiting for this device.");
                        if settings.clicked() {
                            action = Some(BootAction::Settings);
                        }
                    }
                    if retry.clicked() {
                        action = Some(BootAction::Retry);
                    } else if skip.clicked() {
                        action = Some(BootAction::Continue);
                    }
                }
            });
        match action {
            Some(BootAction::Retry) => self.retry(),
            Some(BootAction::Continue) => {
                if let Some((stage, message)) = self.seq.skip() {
                    self.continue_without(stage, message);
                }
            }
            Some(BootAction::Settings) => {
                if let Some((stage, message)) = self.seq.skip() {
                    self.continue_without(stage, message);
                    self.open_audio_settings_on_handoff = true;
                }
            }
            None => {}
        }
        self.frames += 1;
        if self.seq.is_ready() {
            // Show the full bar for at least one painted frame and keep the
            // window up for BOOT_MIN_VISIBLE in total, then open.
            let visible_for = now.saturating_duration_since(shown_at);
            if self.ready_painted && visible_for >= BOOT_MIN_VISIBLE {
                return true;
            }
            self.ready_painted = true;
            ctx.request_repaint_after(BOOT_MIN_VISIBLE.saturating_sub(visible_for));
        } else {
            // Workers report through channels; poll at a calm 30 Hz.
            ctx.request_repaint_after(Duration::from_millis(33));
        }
        false
    }

    /// Hand the finished Studio over.
    fn into_studio(self) -> Studio {
        let mut studio = *self.studio;
        if studio.status == "soundfont bank loaded" {
            studio.status = "ready".into();
        }
        // The banks loaded during boot need no extra graph rebuild.
        studio.soundfont_rebuild_pending = false;
        // Crash recovery: look for sessions that did not close cleanly before
        // this window publishes its own lock, then honour the default template.
        studio.refresh_sessions();
        if let Some(root) = studio.templates_root.clone() {
            // Keep any folder a recoverable autosave still names.
            let keep: Vec<PathBuf> = studio
                .pending_sessions
                .iter()
                .filter_map(|session| session.newest.as_ref())
                .flat_map(|entry| project_file_media(&entry.path))
                .collect();
            sweep_stale_template_instances(&root, &keep);
        }
        if self.initial_demo {
            // The explicit example path: a fresh unsaved demo song.
            if studio.install_unsaved_project(Studio::demo_project()) {
                studio.status = "demo song · save as to keep your changes".into();
            }
        } else {
            studio.open_default_template_if_set();
        }
        if self.open_audio_settings_on_handoff {
            studio.open_settings(SettingsSection::Devices);
        }
        studio.write_own_lock();
        studio
    }
}

/// A catalog worker that can finish after the blank editor opens.
struct BootCatalogJob {
    started: Instant,
    receiver: mpsc::Receiver<Vec<PathBuf>>,
}

impl BootCatalogJob {
    fn poll(
        slot: &mut Option<Self>,
        stage: BootStage,
        ctx: &egui::Context,
    ) -> Result<Option<Vec<PathBuf>>, ()> {
        let Some(job) = slot.as_ref() else { return Ok(None) };
        let result = match job.receiver.try_recv() {
            Ok(paths) => Ok(Some(paths)),
            Err(TryRecvError::Empty) if job.started.elapsed() < stage.timeout() => {
                ctx.request_repaint_after(Duration::from_millis(100));
                return Ok(None);
            }
            Err(_) => Err(()),
        };
        *slot = None;
        result
    }
}

impl Studio {
    fn poll_boot_catalogs(&mut self, ctx: &egui::Context) {
        match BootCatalogJob::poll(&mut self.boot_plugin_catalog, BootStage::PluginScan, ctx) {
            Ok(Some(paths)) => self.install_plugin_scan(paths),
            Ok(None) => {}
            Err(()) => self.error = Some("plug-in catalog did not finish. use Library rescan to retry.".into()),
        }
        match BootCatalogJob::poll(&mut self.boot_soundfont_catalog, BootStage::SoundFonts, ctx) {
            Ok(Some(banks)) => {
                self.install_soundfont_banks(banks);
                // A different project can open while discovery is running.
                self.load_project_soundfonts();
            }
            Ok(None) => {}
            Err(()) => self.soundfont_error = Some("SoundFont search did not finish. use instrument rescan to retry.".into()),
        }
    }
}

/// End a message with exactly one full stop so another can follow it.
fn sentence(message: &str) -> String {
    format!("{}.", message.trim_end().trim_end_matches('.'))
}

/// Worker-thread project load: parse, validate and decode every audio file.
fn load_project_for_boot(
    path: PathBuf,
    rate: u32,
    streaming: bool,
    counter: &BootCounter,
) -> Result<LoadedProject, String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let (project, read_only, warnings) =
        Studio::read_project_file(&path).map_err(|error| format!("could not open {name}: {error}"))?;
    // A damaged manifest must never stop a project from opening. Without a
    // record the file can still be skipped, but relink needs a checksum.
    let manifest = crate::project_media::read_manifest(&path).unwrap_or_default();
    let sources = Studio::project_audio_sources(&project);
    counter.total.store(sources.len(), Ordering::Relaxed);
    let mut media = HashMap::new();
    let mut missing = crate::project_media::missing_impulses(&project, &path, &manifest);
    let mut loader = Studio::new_media_loader(streaming);
    for source in sources {
        let expected = crate::project_media::expected_asset(&manifest, &path, &source);
        match Studio::prepare_audio_file(&mut loader, &source, rate) {
            Ok(prepared) => {
                media.insert(source, prepared);
            }
            Err(reason) if !missing.iter().any(|entry| entry.path == source) => missing.push(crate::project_media::MissingMedia {
                path: source,
                reason,
                expected,
            }),
            Err(_) => {}
        }
        counter.done.fetch_add(1, Ordering::Relaxed);
    }
    Ok(LoadedProject {
        read_only,
        warnings,
        path,
        project,
        media,
        missing,
    })
}

struct BootView<'a> {
    progress: f32,
    stage: BootStage,
    detail: &'a str,
    failure: Option<&'a str>,
    resolved: [bool; 7],
}

/// Number of segments in the progress bar.
const BOOT_SEGMENTS: usize = 42;

fn paint_boot_window(painter: &egui::Painter, rect: Rect, view: &BootView<'_>) {
    painter.rect_filled(rect, 0.0, EG_VOID);
    painter.rect_stroke(
        rect.shrink(0.5),
        0.0,
        Stroke::new(1.0_f32, EG_LINE2),
        egui::StrokeKind::Inside,
    );
    let failed = view.failure.is_some();
    let accent = if failed { EG_REC } else { EG_EMBER };
    let left = rect.left() + 16.0;
    let right = rect.right() - 16.0;

    // Wordmark and identity.
    let mark_top = rect.top() + 14.0;
    eg_dot_matrix(painter, Pos2::new(left, mark_top), "RUSTY", 3.4, EG_EMBER, true);
    let sha: String = crate::RUSTY_BUILD_SHA.chars().take(7).collect();
    painter.text(
        Pos2::new(right, mark_top - 2.0),
        egui::Align2::RIGHT_TOP,
        format!("{} · {sha}", crate::RUSTY_DISPLAY_VERSION),
        eg_mono(10.0),
        EG_ASH,
    );
    eg_label(
        painter,
        Pos2::new(right, mark_top + 24.0),
        egui::Align2::RIGHT_BOTTOM,
        "native linux daw",
        EG_SMOKE,
    );

    // Stage row: LED, stage name, percentage.
    let row_y = rect.top() + 56.0;
    eg_led(painter, Pos2::new(left + 3.0, row_y), true, accent);
    let stage_text = if failed {
        format!("{} · FAILED", view.stage.label())
    } else {
        view.stage.label().to_string()
    };
    eg_label(
        painter,
        Pos2::new(left + 12.0, row_y),
        egui::Align2::LEFT_CENTER,
        &stage_text,
        if failed { EG_REC } else { EG_BONE },
    );
    painter.text(
        Pos2::new(right, row_y),
        egui::Align2::RIGHT_CENTER,
        format!("{:>3}%", (view.progress * 100.0).floor() as u32),
        eg_mono(11.0),
        accent,
    );

    // Segmented bar with stage boundary ticks.
    let bar = Rect::from_min_max(Pos2::new(left, row_y + 11.0), Pos2::new(right, row_y + 21.0));
    painter.rect_filled(bar.expand(2.0), 2.0, EG_CARBON);
    let gap = 2.0;
    let segment_width = (bar.width() - gap * (BOOT_SEGMENTS as f32 - 1.0)) / BOOT_SEGMENTS as f32;
    let lit = view.progress * BOOT_SEGMENTS as f32;
    for index in 0..BOOT_SEGMENTS {
        let x = bar.left() + index as f32 * (segment_width + gap);
        let segment = Rect::from_min_size(Pos2::new(x, bar.top()), Vec2::new(segment_width, bar.height()));
        let fill = lit - index as f32;
        let color = if fill >= 1.0 {
            accent
        } else if fill > 0.0 {
            accent.gamma_multiply(0.35 + 0.5 * fill)
        } else {
            EG_UNLIT
        };
        painter.rect_filled(segment, 1.0, color);
        if fill >= 1.0 && !failed {
            painter.rect_filled(segment.expand(1.5), 2.0, EG_EMBER.gamma_multiply(0.08));
        }
    }
    let stages = BootStage::ALL.len();
    for index in 0..=stages {
        let x = bar.left() + bar.width() * index as f32 / stages as f32;
        let tall = index == 0 || index == stages;
        let color = if index > 0 && view.resolved[index - 1] {
            EG_EMBER_HI.gamma_multiply(0.8)
        } else {
            EG_LINE2
        };
        painter.line_segment(
            [
                Pos2::new(x, bar.bottom() + 4.0),
                Pos2::new(x, bar.bottom() + if tall { 9.0 } else { 7.0 }),
            ],
            Stroke::new(1.0_f32, color),
        );
    }

    // Detail or error text.
    let text_top = bar.bottom() + 14.0;
    if let Some(message) = view.failure {
        let keys = if view.stage == BootStage::AudioEngine { 3.0 } else { 2.0 };
        let width = (right - left - keys * 92.0 - (keys - 1.0) * 8.0 - 12.0).max(1.0);
        let galley = painter.layout(
            message.to_string(),
            eg_mono(9.5),
            EG_BONE,
            width,
        );
        // Two lines at most; the full text is in the main window's error bar.
        let clip = Rect::from_min_size(Pos2::new(left, text_top), Vec2::new(width, 26.0));
        painter
            .with_clip_rect(clip)
            .galley(clip.min, galley, EG_BONE);
    } else {
        eg_label(
            painter,
            Pos2::new(left, text_top + 6.0),
            egui::Align2::LEFT_CENTER,
            view.detail,
            EG_ASH,
        );
        eg_label(
            painter,
            Pos2::new(right, rect.bottom() - 12.0),
            egui::Align2::RIGHT_CENTER,
            "esc to quit",
            EG_SMOKE,
        );
    }
}

/// Where the main window's last size is kept between launches.
fn window_size_path() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(".config/rustie/window-size")
}

/// Parse "WIDTH HEIGHT" and clamp it to the minimum and the monitor.
fn parse_window_size(text: &str, monitor: Option<Vec2>) -> Option<Vec2> {
    let mut parts = text.split_whitespace().map(str::parse::<f32>);
    let (Some(Ok(width)), Some(Ok(height))) = (parts.next(), parts.next()) else {
        return None;
    };
    if !width.is_finite() || !height.is_finite() {
        return None;
    }
    let mut size = Vec2::new(width, height).max(MAIN_WINDOW_MIN);
    if let Some(monitor) = monitor.filter(|m| m.x > 1.0 && m.y > 1.0) {
        size = size.min(monitor.max(MAIN_WINDOW_MIN));
    }
    Some(size)
}

/// Centre the main window on the loading window, so that it stays on the same
/// monitor under X11 and XWayland. Without the loading window's rectangle,
/// centre on a monitor at the origin.
fn main_window_position(monitor: Option<Vec2>, splash: Option<Rect>, size: Vec2) -> Option<Pos2> {
    let position = match splash {
        Some(splash) => splash.center() - size / 2.0,
        None => ((monitor.filter(|m| m.x > 1.0 && m.y > 1.0)? - size) / 2.0).to_pos2(),
    };
    Some(position.max(Pos2::ZERO))
}

/// Grow the loading rectangle into the main window: resizable, decorated,
/// saved or default size, centred where the platform allows positioning
/// (Wayland compositors place windows themselves and ignore the position).
fn open_main_window(ctx: &egui::Context) {
    let monitor = ctx.input(|i| i.viewport().monitor_size);
    let size = fs::read_to_string(window_size_path())
        .ok()
        .and_then(|text| parse_window_size(&text, monitor))
        .unwrap_or(MAIN_WINDOW_SIZE);
    let size = match monitor.filter(|m| m.x > 1.0 && m.y > 1.0) {
        Some(monitor) => size.min(monitor),
        None => size,
    };
    use egui::ViewportCommand as Cmd;
    // The loading window is fixed-size. On Wayland, winit keeps that size as
    // the maximum even after resizing is turned back on, and a minimum above
    // the maximum is a protocol error that kills the app (GNOME: "Invalid
    // min/max size"). Clear the maximum before anything else.
    ctx.send_viewport_cmd(Cmd::MaxInnerSize(Vec2::INFINITY));
    ctx.send_viewport_cmd(Cmd::Resizable(true));
    ctx.send_viewport_cmd(Cmd::Decorations(true));
    ctx.send_viewport_cmd(Cmd::InnerSize(size));
    ctx.send_viewport_cmd(Cmd::MinInnerSize(MAIN_WINDOW_MIN.min(size)));
    let splash = ctx.input(|i| i.viewport().outer_rect);
    if let Some(position) = main_window_position(monitor, splash, size) {
        ctx.send_viewport_cmd(Cmd::OuterPosition(position));
    }
    ctx.request_repaint();
}

enum AppPhase {
    Loading(Box<Boot>),
    Running(Box<Studio>),
    /// Momentary placeholder while switching phases.
    Switching,
}

/// One-shot startup timings, appended to `~/.cache/rusty/startup.log`.
/// `cold` means this profile had no saved window size yet, so it is the
/// first launch; a later launch is warm. Times are measured, never assumed.
struct StartupTrace {
    process_start: Instant,
    splash_at: Option<Instant>,
    handoff_at: Option<Instant>,
    first_input_at: Option<Instant>,
    boot_logged: bool,
    cold: bool,
}

fn startup_log_path() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(".cache/rusty/startup.log"))
}

fn append_startup_log(line: &str) {
    let Some(path) = startup_log_path() else {
        return;
    };
    if let Some(dir) = path.parent()
        && std::fs::create_dir_all(dir).is_err()
    {
        return;
    }
    use std::io::Write as _;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}

impl StartupTrace {
    fn new(process_start: Instant) -> Self {
        Self {
            process_start,
            splash_at: None,
            handoff_at: None,
            first_input_at: None,
            boot_logged: false,
            // A saved window size, or any earlier startup log, proves this
            // profile has launched before.
            cold: !window_size_path().exists()
                && !startup_log_path().is_some_and(|path| path.exists()),
        }
    }

    fn mark_splash(&mut self) {
        self.splash_at.get_or_insert_with(Instant::now);
    }

    fn mark_handoff(&mut self) {
        self.handoff_at = Some(Instant::now());
    }

    fn mark_input(&mut self, ctx: &egui::Context) {
        if self.first_input_at.is_some() {
            return;
        }
        let kind = ctx.input(|input| {
            if input.pointer.any_click() {
                Some("click")
            } else if input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Key { pressed: true, .. }))
            {
                Some("key")
            } else {
                None
            }
        });
        let Some(kind) = kind else { return };
        let now = Instant::now();
        self.first_input_at = Some(now);
        if let Some(handoff) = self.handoff_at {
            append_startup_log(&format!(
                "unix={} first_raw_input={kind} after_handoff_ms={:.1}",
                unix_seconds(),
                now.saturating_duration_since(handoff).as_secs_f64() * 1000.0
            ));
        }
    }

    fn log_boot(&mut self) {
        if self.boot_logged {
            return;
        }
        let Some(handoff) = self.handoff_at else {
            return;
        };
        self.boot_logged = true;
        let splash = self.splash_at.unwrap_or(handoff);
        append_startup_log(&format!(
            "unix={} boot profile={} process_to_splash_ms={:.1} splash_to_handoff_ms={:.1} process_to_handoff_ms={:.1}",
            unix_seconds(),
            if self.cold { "cold" } else { "warm" },
            splash.saturating_duration_since(self.process_start).as_secs_f64() * 1000.0,
            handoff.saturating_duration_since(splash).as_secs_f64() * 1000.0,
            handoff.saturating_duration_since(self.process_start).as_secs_f64() * 1000.0,
        ));
    }
}

fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// The eframe app: the loading window first, then the Studio.
pub struct RustyApp {
    phase: AppPhase,
    last_size: Option<Vec2>,
    startup: StartupTrace,
}

impl RustyApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        initial_project: Option<PathBuf>,
        initial_demo: bool,
        process_start: Instant,
    ) -> Self {
        Self {
            phase: AppPhase::Loading(Box::new(Boot::new(cc, initial_project, initial_demo))),
            last_size: None,
            startup: StartupTrace::new(process_start),
        }
    }

    /// Initial viewport: the small undecorated loading rectangle.
    pub fn boot_viewport(title: &str) -> egui::ViewportBuilder {
        egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size(BOOT_WINDOW_SIZE)
            .with_min_inner_size(BOOT_WINDOW_SIZE)
            .with_decorations(false)
            .with_resizable(false)
    }
}

impl eframe::App for RustyApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let AppPhase::Loading(boot) = &mut self.phase {
            self.startup.mark_splash();
            if boot.ui(ctx)
                && let AppPhase::Loading(boot) =
                    std::mem::replace(&mut self.phase, AppPhase::Switching)
            {
                // Build the Studio first: a default template can still load
                // media synchronously, so handoff must include that work.
                let studio = boot.into_studio();
                open_main_window(ctx);
                self.startup.mark_handoff();
                self.startup.log_boot();
                self.phase = AppPhase::Running(Box::new(studio));
                return;
            }
        }
        if let AppPhase::Running(studio) = &mut self.phase {
            self.startup.mark_input(ctx);
            studio.update(ctx, frame);
            let (size, maximized) = ctx.input(|i| {
                let viewport = i.viewport();
                (
                    viewport.inner_rect.map(|r| r.size()),
                    viewport.maximized == Some(true) || viewport.fullscreen == Some(true),
                )
            });
            if let Some(size) = size.filter(|s| !maximized && s.x >= MAIN_WINDOW_MIN.x * 0.9) {
                self.last_size = Some(size);
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // A Save still running on its thread finishes before the app quits.
        if let AppPhase::Running(studio) = &mut self.phase {
            studio.computer_keyboard_release_all();
            studio.midi_close_outputs();
            // A New Project waiting on a save must not start while quitting.
            studio.pending_after_save = None;
            // Finalize/join any active or draining take before releasing the
            // window lock so no writer is stranded with an unfinished partial.
            let recording = studio.recorder.is_some();
            studio.wait_for_recording_finalization();
            // First, so the autosave lands beside the project's final name.
            studio.wait_for_save();
            if recording {
                studio.autosave_take_before_exit();
            }
            // A clean exit releases this window's lock and its template media
            // copies; a crash leaves both for the next start to sweep.
            studio.discard_template_instance();
            studio.flush_deferred_instance_cleanup();
            studio.release_own_lock();
        }
        if let Some(size) = self.last_size {
            let path = window_size_path();
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(path, format!("{} {}\n", size.x.round(), size.y.round()));
        }
    }
}

#[cfg(test)]
mod boot_tests {
    use super::*;

    #[test]
    fn the_main_window_stays_on_the_loading_windows_monitor() {
        let size = Vec2::new(1000.0, 600.0);
        let monitor = Some(Vec2::new(1920.0, 1080.0));
        let splash = Rect::from_center_size(Pos2::new(2880.0, 540.0), Vec2::new(400.0, 200.0));
        assert_eq!(
            main_window_position(monitor, Some(splash), size),
            Some(Pos2::new(2380.0, 240.0))
        );
        assert_eq!(
            main_window_position(monitor, None, size),
            Some(Pos2::new(460.0, 240.0))
        );
        assert_eq!(main_window_position(None, None, size), None);
    }

    #[test]
    fn boot_honors_the_selected_alsa_rate_before_opening_the_pcm() {
        assert_eq!(boot_audio_rate(Backend::Alsa, Some(48_000), None, || 44_100), 48_000);
        assert_eq!(boot_audio_rate(Backend::Alsa, None, None, || 44_100), 44_100);
        assert_eq!(boot_audio_rate(Backend::Jack, Some(48_000), Some(96_000), || 44_100), 96_000);
    }

    #[test]
    fn no_output_boot_failure_keeps_the_stage_and_backend_reason() {
        let message = audio_open_failure_message(
            "no supported audio output: JACK: server is not running",
        );
        let now = Instant::now();
        let mut seq = BootSequence::new();
        seq.start(BootStage::AudioEngine, now);
        seq.fail(BootStage::AudioEngine, message);

        assert_eq!(
            seq.failure(),
            Some((
                BootStage::AudioEngine,
                "no supported audio output opened: JACK: server is not running",
            ))
        );
    }

    fn finish_work(seq: &mut BootSequence, now: Instant) {
        for stage in BootStage::ALL {
            if stage != BootStage::Ready {
                seq.start(stage, now);
                seq.finish(stage);
            }
        }
    }

    #[test]
    fn progress_is_monotonic_and_full_only_when_ready() {
        let now = Instant::now();
        let mut seq = BootSequence::new();
        let mut last = seq.progress();
        assert_eq!(last, 0.0);
        for stage in BootStage::ALL {
            if stage == BootStage::Ready {
                continue;
            }
            seq.start(stage, now);
            seq.advance(stage, 0.5);
            let mid = seq.progress();
            assert!(mid >= last, "{stage:?} moved the bar back");
            seq.advance(stage, 0.2);
            assert!(seq.progress() >= mid, "advance must not move back");
            seq.finish(stage);
            let next = seq.progress();
            assert!(next > mid);
            assert!(next < 1.0, "bar is full before READY");
            last = next;
        }
        assert!(!seq.is_ready());
        seq.start(BootStage::Ready, now);
        seq.finish(BootStage::Ready);
        assert!(seq.is_ready());
        assert_eq!(seq.progress(), 1.0);
    }

    #[test]
    fn ready_only_after_every_stage() {
        let now = Instant::now();
        let mut seq = BootSequence::new();
        for stage in BootStage::ALL.into_iter().filter(|s| *s != BootStage::SoundFonts) {
            if stage != BootStage::Ready {
                seq.start(stage, now);
                seq.finish(stage);
            }
        }
        seq.finish(BootStage::Ready);
        assert!(!seq.is_ready(), "READY with SoundFonts still pending");
        assert_eq!(seq.current(), BootStage::SoundFonts);
        seq.start(BootStage::SoundFonts, now);
        seq.finish(BootStage::SoundFonts);
        assert!(seq.work_resolved());
        seq.finish(BootStage::Ready);
        assert!(seq.is_ready());
        assert_eq!(seq.current(), BootStage::Ready);
    }

    #[test]
    fn failure_offers_retry_and_continue_without_losing_progress() {
        let now = Instant::now();
        let mut seq = BootSequence::new();
        seq.start(BootStage::Fonts, now);
        seq.finish(BootStage::Fonts);
        seq.start(BootStage::AudioEngine, now);
        seq.advance(BootStage::AudioEngine, 0.6);
        let before = seq.progress();
        seq.fail(BootStage::AudioEngine, "No audio output: device busy");
        assert_eq!(
            seq.failure(),
            Some((BootStage::AudioEngine, "No audio output: device busy"))
        );
        assert_eq!(seq.progress(), before, "a failure must not move the bar back");
        // RETRY makes the stage pending again; the bar holds.
        assert_eq!(seq.retry(), Some(BootStage::AudioEngine));
        assert!(seq.is_pending(BootStage::AudioEngine));
        assert!(seq.failure().is_none());
        assert_eq!(seq.progress(), before);
        // Fail again and CONTINUE: the stage counts as resolved.
        seq.start(BootStage::AudioEngine, now);
        seq.fail(BootStage::AudioEngine, "still busy");
        let (stage, message) = seq.skip().expect("a failure to skip");
        assert_eq!(stage, BootStage::AudioEngine);
        assert_eq!(message, "still busy");
        assert!(seq.resolved(BootStage::AudioEngine));
        finish_work(&mut seq, now);
        seq.finish(BootStage::Ready);
        assert!(seq.is_ready());
    }

    #[test]
    fn running_stages_time_out_into_a_failure() {
        let now = Instant::now();
        let mut seq = BootSequence::new();
        seq.start(BootStage::Library, now);
        seq.expire(now + Duration::from_secs(1));
        assert!(seq.failure().is_none());
        seq.expire(now + BootStage::Library.timeout() + Duration::from_secs(1));
        let (stage, message) = seq.failure().expect("timed out");
        assert_eq!(stage, BootStage::Library);
        assert!(message.contains("did not finish"), "{message}");
        // Done stages never expire.
        seq.start(BootStage::Fonts, now);
        seq.finish(BootStage::Fonts);
        seq.expire(now + Duration::from_secs(3600));
        assert!(seq.resolved(BootStage::Fonts));
    }

    #[test]
    fn saved_window_size_is_clamped() {
        assert_eq!(parse_window_size("1600 1000", None), Some(Vec2::new(1600.0, 1000.0)));
        assert_eq!(parse_window_size("200 100", None), Some(MAIN_WINDOW_MIN));
        assert_eq!(
            parse_window_size("4000 3000", Some(Vec2::new(1920.0, 1080.0))),
            Some(Vec2::new(1920.0, 1080.0))
        );
        assert_eq!(parse_window_size("wide", None), None);
        assert_eq!(parse_window_size("NaN 900", None), None);
    }

    #[test]
    fn main_window_clears_the_loading_maximum_before_raising_the_minimum() {
        let ctx = egui::Context::default();
        let output = ctx.run(egui::RawInput::default(), open_main_window);
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        let position = |wanted: fn(&egui::ViewportCommand) -> bool| {
            commands.iter().position(wanted).expect("command sent")
        };
        let clear_max = position(|c| {
            matches!(c, egui::ViewportCommand::MaxInnerSize(s) if *s == Vec2::INFINITY)
        });
        let resizable = position(|c| matches!(c, egui::ViewportCommand::Resizable(true)));
        let min = position(|c| matches!(c, egui::ViewportCommand::MinInnerSize(_)));
        // Wayland rejects min > max; the loading window left max at 420x140.
        assert!(clear_max < resizable && clear_max < min, "{commands:?}");
    }

    #[test]
    fn boot_project_loader_reports_bad_files() {
        let dir = std::env::temp_dir().join(format!("rusty-boot-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("broken.rusty");
        fs::write(&bad, b"{ not json").unwrap();
        let counter = BootCounter::default();
        let error = load_project_for_boot(bad, 48_000, true, &counter)
            .err()
            .expect("broken file is an error");
        assert!(error.contains("broken.rusty"), "{error}");

        let good = dir.join("starter.rusty");
        let studio = Studio::with_sample_rate(48_000);
        fs::write(&good, serde_json::to_vec(&studio.project).unwrap()).unwrap();
        let loaded = load_project_for_boot(good, 48_000, true, &counter).expect("valid project");
        assert_eq!(loaded.project.tracks.len(), studio.project.tracks.len());
        assert!(loaded.missing.is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn boot_window_paints_every_stage_and_the_failure() {
        let ctx = eg_test_context();
        for (index, stage) in BootStage::ALL.into_iter().enumerate() {
            let failure = (index == 1).then_some("No audio output: no device");
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    paint_boot_window(
                        ui.painter(),
                        Rect::from_min_size(Pos2::ZERO, BOOT_WINDOW_SIZE),
                        &BootView {
                            progress: index as f32 / 7.0,
                            stage,
                            detail: "DETAIL",
                            failure,
                            resolved: [false; 7],
                        },
                    );
                });
            });
        }
    }
}
