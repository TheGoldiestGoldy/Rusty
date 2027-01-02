// SPDX-License-Identifier: GPL-3.0-or-later
//! Linux audio layer for CPAL and opt-in native PipeWire.
//! Default preference is PulseAudio on hosts where it owns physical playback.
//!
//! The render callback does not allocate, lock, log, call D-Bus, or touch files.
//! Device enumeration, negotiation, and stream creation happen off-thread.

use std::{
    collections::BTreeSet,
    fmt,
    ops::DerefMut,
    sync::{
        Arc,
        atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

use cpal::{
    Device, SampleFormat, Stream, StreamConfig, SupportedBufferSize,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};

use serde::{Deserialize, Serialize};

use crate::alsa_reserve::{CardReservation, Cards};
use crate::{
    engine::{Controller, RenderEngine, create_engine},
    graph::AudioGraph,
    process,
    realtime::{self, PriorityStatus},
};

#[path = "driver_devices.rs"]
mod devices;
#[path = "driver_process.rs"]
mod in_process;
pub use devices::{
    DeviceChoice, JACK_CONTROL_ARG, JackGraph, JackRoute, alsa_input_channels, direct_input_device,
    direct_input_devices, opened_device_matches, run_jack_control, set_jack_control_executable,
};
use devices::{alsa_channel_limit, device_key, devices_for_direction};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Backend {
    Jack,
    Alsa,
    PulseAudio,
    PipeWire,
}

/// Why the opened stream did or did not receive a fixed buffer period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BufferSelection {
    /// The fixed period was submitted in the stream request.
    Fixed,
    /// No fixed period by design: JACK's server quantum, the sound server's
    /// own default, or the documented diagnostic default.
    ServerManaged,
    /// The saved period is outside the range this backend offers.
    Unsupported { requested: u32, min: u32, max: u32 },
    /// The backend does not say which periods it supports.
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriverConfig {
    pub backend_preference: Backend,
    pub device_name_contains: Option<String>,
    /// An exact output selection disallows backend or device substitution.
    #[serde(with = "device_id_text")]
    pub device_id: Option<cpal::DeviceId>,
    pub sample_rate: u32,
    /// JACK's quantum is server-controlled and cannot be overridden by CPAL.
    pub buffer_frames: u32,
    /// Ask for real-time scheduling for ALSA callback via RLIMIT_RTPRIO or RTKit.
    pub promote_realtime: bool,
    /// Only used in the app itself: native PipeWire has no engine process.
    #[cfg(feature = "native-pipewire")]
    #[serde(skip)]
    pub pipewire: crate::driver_pipewire::PipeWireConfig,
}

/// A device as the text its backend prints and parses.
mod device_id_text {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

    pub fn serialize<S: Serializer>(
        id: &Option<cpal::DeviceId>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        id.as_ref().map(ToString::to_string).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<cpal::DeviceId>, D::Error> {
        Option::<String>::deserialize(deserializer)?
            .map(|text| text.parse().map_err(D::Error::custom))
            .transpose()
    }
}

impl Default for DriverConfig {
    fn default() -> Self {
        Self {
            backend_preference: Backend::Alsa,
            device_name_contains: None,
            device_id: None,
            sample_rate: 48_000,
            buffer_frames: 128,
            promote_realtime: true,
            #[cfg(feature = "native-pipewire")]
            pipewire: crate::driver_pipewire::PipeWireConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriverInfo {
    pub backend: String,
    pub device: String,
    /// Identifier reported by the backend, which may represent a default route.
    pub device_id: String,
    pub sample_rate: u32,
    pub channels: u16,
    /// Width of the verified physical route, or zero for an ambiguous alias.
    pub physical_output_channels: u16,
    /// None = server/driver selects quantum.
    pub requested_fixed_buffer_frames: Option<u32>,
    /// Why a fixed period was or was not submitted.
    pub buffer_selection: BufferSelection,
    /// The period the opened backend reports. It can differ from the request
    /// (PulseAudio rounds, ALSA adjusts); for PulseAudio this is CPAL's
    /// minimum request length, not a hardware period. Captured at stream open:
    /// JACK's quantum can change later and this value would then be stale.
    pub negotiated_buffer_frames: Option<u32>,
    /// JACK's quantum reported by the selected server before callbacks start.
    pub jack_buffer_frames_at_open: Option<u32>,
    pub jack_route: Option<JackRoute>,
    pub rt_scheduling: PriorityStatus,
    /// Real-time workers at stream open (0 = one core). Grants can change later.
    pub render_workers: usize,
}

impl DriverInfo {
    /// Use the opened stream's reported period while accounting for shorter
    /// callbacks. The fixed period requested in settings can be rounded by
    /// ALSA or renegotiated by PulseAudio.
    fn spatial_buffer_frames(&self, negotiated: Option<u32>, observed: u32) -> u32 {
        let selected = negotiated
            .filter(|frames| *frames > 0)
            .or(self.jack_buffer_frames_at_open)
            .unwrap_or(32);
        if observed == 0 {
            selected
        } else {
            selected.min(observed)
        }
    }

    fn check_spatial_workload(&self, workload: u64, frames: u32) -> Result<(), DriverError> {
        if workload > crate::spatial::live_spatial_render_budget(self.sample_rate, frames) {
            return Err(DriverError::UnsupportedConfig(format!(
                "convolution exceeds the {} playback budget at {frames} frames. raise the active audio buffer or reduce impulse size.",
                self.backend,
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub enum DriverError {
    InvalidConfig(String),
    NoDevice(String),
    UnsupportedConfig(String),
    Cpal(String),
}

impl fmt::Display for DriverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(s)
            | Self::NoDevice(s)
            | Self::UnsupportedConfig(s)
            | Self::Cpal(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for DriverError {}

/// The longest a closing stream may hold the control thread for its fade, plus
/// three device blocks.
const CLOSE_FADE_LIMIT: Duration = Duration::from_millis(120);

/// A stream opened by this process.
struct LocalOutput {
    // Dropped on the owning control thread when AudioDriver is dropped.
    stream: Stream,
    // Declared after the stream so the PCM closes before the card goes back.
    _card: Option<Arc<CardReservation>>,
}

impl LocalOutput {
    /// The period of the open stream, if the backend reports one.
    fn buffer_frames(&self) -> Option<u32> {
        self.stream.buffer_size().ok()
    }
}

/// Where the output stream runs.
enum Output {
    Here(LocalOutput),
    EngineProcess(in_process::ProcessOutput),
    #[cfg(feature = "native-pipewire")]
    PipeWire(crate::driver_pipewire::PipeWireStream),
}

impl Output {
    /// The process that has the stream open.
    fn process(&self) -> u32 {
        match self {
            Self::EngineProcess(output) => output.process(),
            _ => std::process::id(),
        }
    }

    fn buffer_frames(&self, info: &DriverInfo) -> Option<u32> {
        match self {
            Self::Here(output) => output.buffer_frames(),
            Self::EngineProcess(_) => info.negotiated_buffer_frames,
            #[cfg(feature = "native-pipewire")]
            Self::PipeWire(_) => None,
        }
    }
}

/// What the graph asks of its output.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct OutputNeeds {
    channels: usize,
    /// See [`AudioGraph::spatial_workload_frames`].
    workload: u64,
}

/// An opened output and what is known about it.
#[derive(Serialize, Deserialize)]
struct OpenedOutput<T> {
    output: T,
    info: DriverInfo,
    fallback_reason: Option<String>,
    jack_before: Option<BTreeSet<String>>,
}

impl<T> OpenedOutput<T> {
    /// The output, and the rest without it.
    fn split(self) -> (T, OpenedOutput<()>) {
        let rest = OpenedOutput {
            output: (),
            info: self.info,
            fallback_reason: self.fallback_reason,
            jack_before: self.jack_before,
        };
        (self.output, rest)
    }
}

pub struct AudioDriver {
    output: Output,
    controller: Controller,
    info: DriverInfo,
    startup: Arc<StartupTiming>,
    fallback_reason: Option<String>,
    // Retain the original client inventory only until the post-open query succeeds.
    jack_before: Option<BTreeSet<String>>,
}

// Zero means the callback has not arrived; elapsed nanoseconds are stored plus
// one so an immediate callback remains distinguishable from a pending stream.
#[doc(hidden)]
pub struct StartupTiming {
    opened_ns: u64,
    first_callback_plus_one_ns: AtomicU64,
}

impl StartupTiming {
    #[doc(hidden)]
    pub fn new(opened_ns: u64) -> Self {
        Self {
            opened_ns,
            first_callback_plus_one_ns: AtomicU64::new(0),
        }
    }

    fn record_first_callback(&self, now_ns: u64) {
        let elapsed = now_ns.saturating_sub(self.opened_ns).saturating_add(1);
        let _ = self.first_callback_plus_one_ns.compare_exchange(
            0,
            elapsed,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }

    /// Record the existing callback clock reading once; this boundary excludes
    /// acquiring the clock and the remaining backend and rendering operations.
    #[doc(hidden)]
    pub fn on_callback(&self, first_callback: &mut bool, now_ns: u64) {
        if *first_callback {
            self.record_first_callback(now_ns);
            *first_callback = false;
        }
    }

    #[doc(hidden)]
    pub fn elapsed(&self) -> Option<Duration> {
        self.first_callback_plus_one_ns
            .load(Ordering::Relaxed)
            .checked_sub(1)
            .map(Duration::from_nanos)
    }
}

impl AudioDriver {
    /// Stop the transport and let its short fade reach the device, so that
    /// closing the stream next does not cut a running sound. Waits for the
    /// fade plus the output delay, and never longer than `CLOSE_FADE_LIMIT` and
    /// three blocks.
    /// Control thread only.
    pub fn fade_out(&mut self) {
        let telemetry = Arc::clone(self.telemetry());
        if telemetry.health.stopped()
            || self
                .controller
                .immediate(crate::EngineCommand::Stop)
                .is_err()
        {
            return;
        }
        // The block in progress may have read its commands already. The next
        // one starts the fade; wait until it and the fade are rendered.
        let block = u64::from(telemetry.health.last_buffer_frames.load(Ordering::Relaxed));
        let blocks = Duration::from_secs_f64(
            (3 * block.min(2_048)) as f64 / f64::from(self.info.sample_rate.max(1)),
        );
        let deadline = std::time::Instant::now() + CLOSE_FADE_LIMIT + blocks;
        let rendered = telemetry.rendered_frames.load(Ordering::Relaxed);
        let faded = rendered + 2 * block + u64::from(self.info.sample_rate) / 200 + 1;
        while telemetry.rendered_frames.load(Ordering::Relaxed) < faded {
            if std::time::Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        // Rendered is not heard yet: the device still holds this much.
        let delay = Duration::from_micros(
            telemetry
                .predicted_playback_delay_us
                .load(Ordering::Relaxed),
        );
        std::thread::sleep(
            delay.min(deadline.saturating_duration_since(std::time::Instant::now())),
        );
    }

    pub fn start(graph: AudioGraph, desired: &DriverConfig) -> Result<Self, DriverError> {
        if graph.has_blocking_media() {
            return Err(DriverError::InvalidConfig(
                "blocking media requires the offline renderer".into(),
            ));
        }
        let opened_ns = crate::health::monotonic_ns();
        if ![44_100, 48_000, 88_200, 96_000].contains(&desired.sample_rate) {
            return Err(DriverError::InvalidConfig(
                "sample rate must be 44100, 48000, 88200 or 96000".into(),
            ));
        }
        if !(32..=2048).contains(&desired.buffer_frames) {
            return Err(DriverError::InvalidConfig(
                "buffer frames must be 32..=2048".into(),
            ));
        }
        if graph.sample_rate() != desired.sample_rate {
            return Err(DriverError::InvalidConfig(
                "graph sample rate must match device sample rate".into(),
            ));
        }

        #[cfg(not(feature = "native-pipewire"))]
        let fallback_reason = (desired.backend_preference == Backend::PipeWire)
            .then(|| "this build has no native PipeWire support".into());
        #[cfg(feature = "native-pipewire")]
        let (graph, fallback_reason) = if desired.backend_preference == Backend::PipeWire {
            match crate::driver_pipewire::PipeWireStream::start(graph, desired, opened_ns) {
                Ok((stream, controller, info, startup)) => {
                    return Ok(Self {
                        output: Output::PipeWire(stream),
                        controller,
                        info,
                        startup,
                        fallback_reason: None,
                        jack_before: None,
                    });
                }
                Err((graph, reason)) => (*graph, Some(reason)),
            }
        } else {
            (graph, None)
        };
        Self::start_cpal(graph, desired, opened_ns, fallback_reason)
    }

    /// CPAL consumes the graph when building the callback. Its fallback is
    /// therefore limited to supported-device discovery.
    fn start_cpal(
        graph: AudioGraph,
        desired: &DriverConfig,
        opened_ns: u64,
        fallback_reason: Option<String>,
    ) -> Result<Self, DriverError> {
        let needs = OutputNeeds {
            channels: graph.required_output_channels(),
            workload: graph.spatial_workload_frames(),
        };
        if process::prepared() && !graph.is_shared() {
            return Err(DriverError::InvalidConfig(
                "playback graph was not built in shared audio memory".into(),
            ));
        }
        let process = process::engine().map_err(DriverError::Cpal)?;
        let (mut controller, engine, startup) = process::shared(|| {
            let (controller, mut engine) = create_engine(graph);
            engine.soften_transport_cuts();
            (controller, engine, Arc::new(StartupTiming::new(opened_ns)))
        });
        let (output, opened) = if let Some(process) = &process {
            controller.require_shared_graphs = true;
            let (output, opened) = in_process::open(
                process,
                &controller,
                engine,
                Arc::clone(&startup),
                desired,
                needs,
                fallback_reason,
            )?;
            (Output::EngineProcess(output), opened)
        } else {
            let opened = open_output(
                Box::new(engine),
                Arc::clone(&startup),
                desired,
                needs,
                fallback_reason,
            )?;
            let (output, opened) = opened.split();
            (Output::Here(output), opened)
        };
        Ok(Self {
            output,
            controller,
            info: opened.info,
            startup,
            fallback_reason: opened.fallback_reason,
            jack_before: opened.jack_before,
        })
    }
    pub fn controller(&mut self) -> &mut Controller {
        &mut self.controller
    }

    /// See [`Controller::live_midi_sender`].
    pub fn live_midi_sender(&self) -> crate::live_midi::LiveMidiSender {
        self.controller.live_midi_sender()
    }

    pub fn info(&self) -> &DriverInfo {
        &self.info
    }

    /// Say whether the callback has stopped coming. A stream in the engine
    /// process that does not come back is then closed without a long wait.
    pub fn set_stalled(&self, stalled: bool) {
        if let Output::EngineProcess(output) = &self.output {
            output.set_stalled(stalled);
        }
    }

    /// Whether a crash of the audio engine leaves this program running.
    pub fn in_own_process(&self) -> bool {
        matches!(self.output, Output::EngineProcess(_))
    }

    /// Use a fresh background snapshot, never a new synchronous server query.
    /// Without the original inventory we cannot safely attribute the client.
    pub fn retry_jack_route(&mut self, graph: &JackGraph) {
        if let Some(before) = &self.jack_before
            && let Some(route) = JackRoute::from_snapshot(
                graph,
                before,
                self.output.process(),
                false,
                usize::from(self.info.channels),
            )
        {
            self.info.jack_route = Some(route);
            self.jack_before = None;
        }
    }

    /// Let a test treat its silent output as another device.
    #[cfg(feature = "test-gates")]
    #[doc(hidden)]
    pub fn pretend(&mut self, backend: Backend, device: &str, id: &str, route: Option<JackRoute>) {
        self.info.backend = format!("{backend:?}");
        self.info.device = device.into();
        self.info.device_id = cpal::DeviceId::new(host_id(backend), id).to_string();
        self.info.jack_route = route;
    }

    pub fn fallback_reason(&self) -> Option<&str> {
        self.fallback_reason.as_deref()
    }

    #[cfg(feature = "native-pipewire")]
    pub fn pipewire_capture(&self) -> Option<&crate::driver_pipewire::PipeWireCapture> {
        match &self.output {
            Output::PipeWire(stream) => Some(stream.capture()),
            _ => None,
        }
    }

    /// Time from entering `start` to the first output callback. `None` means
    /// the stream has not called back yet, including after the startup wait.
    pub fn startup_to_first_callback(&self) -> Option<Duration> {
        self.startup.elapsed()
    }

    pub fn telemetry(&self) -> &std::sync::Arc<crate::engine::EngineTelemetry> {
        self.controller.telemetry()
    }

    pub fn spatial_buffer_frames(&self) -> u32 {
        self.info.spatial_buffer_frames(
            self.output.buffer_frames(&self.info),
            self.observed_buffer_frames(),
        )
    }

    pub fn check_spatial_workload(&self, workload: u64) -> Result<(), DriverError> {
        if workload == 0 {
            return Ok(());
        }
        self.info
            .check_spatial_workload(workload, self.spatial_buffer_frames())
    }

    fn observed_buffer_frames(&self) -> u32 {
        self.telemetry()
            .health
            .last_buffer_frames
            .load(Ordering::Relaxed)
    }

    /// Reuse this open output stream for a new graph. Returns the graph when the
    /// sample rate differs or two swaps are already in flight; the caller should
    /// then open a fresh driver. See `Controller::replace_graph`.
    pub fn replace_graph(&mut self, graph: AudioGraph) -> Result<(), Box<AudioGraph>> {
        if graph.sample_rate() != self.info.sample_rate
            || graph.required_output_channels() > usize::from(self.info.channels)
            || self
                .check_spatial_workload(graph.spatial_workload_frames())
                .is_err()
        {
            return Err(Box::new(graph));
        }
        let result = self.controller.replace_graph(graph);
        if result.is_ok() {
            #[cfg(feature = "test-gates")]
            {
                let telemetry = Arc::clone(self.controller.telemetry());
                crate::media::test_gates::install_pending_output_capture(&telemetry);
            }
        }
        result
    }

    /// Swap in a new graph while playing (see `Controller::replace_graph_live`).
    /// Returns the graph when the rate differs or the swap ring is full.
    pub fn replace_graph_live(
        &mut self,
        graph: AudioGraph,
        revision: u64,
    ) -> Result<(), Box<AudioGraph>> {
        if graph.sample_rate() != self.info.sample_rate
            || graph.required_output_channels() > usize::from(self.info.channels)
            || self
                .check_spatial_workload(graph.spatial_workload_frames())
                .is_err()
        {
            return Err(Box::new(graph));
        }
        let result = self.controller.replace_graph_live(graph, revision);
        if result.is_ok() {
            #[cfg(feature = "test-gates")]
            {
                let telemetry = Arc::clone(self.controller.telemetry());
                crate::media::test_gates::install_pending_output_capture(&telemetry);
            }
        }
        result
    }

    pub fn stop(self) {}
}

/// Open the device and start its callback, which renders with `processor`.
///
/// Runs in the process that owns the sound card. When it fails, the callback
/// and `processor` are dropped, though a sound server may take a moment.
fn open_output<E>(
    mut processor: E,
    startup: Arc<StartupTiming>,
    desired: &DriverConfig,
    needs: OutputNeeds,
    fallback_reason: Option<String>,
) -> Result<OpenedOutput<LocalOutput>, DriverError>
where
    E: DerefMut<Target = RenderEngine> + Send + 'static,
{
    let order = match desired.backend_preference {
        Backend::Jack => [Backend::Jack, Backend::PulseAudio, Backend::Alsa],
        Backend::Alsa => [Backend::Alsa, Backend::PulseAudio, Backend::Jack],
        Backend::PulseAudio | Backend::PipeWire => {
            [Backend::PulseAudio, Backend::Alsa, Backend::Jack]
        }
    };
    let minimum_channels = needs.channels;
    let jack_graph = (desired.backend_preference == Backend::Jack)
        .then(JackGraph::open)
        .flatten();
    let jack_ports = jack_graph
        .as_ref()
        .and_then(|graph| graph.system_ports(false));
    let mut selected = None;
    let mut attempts: Vec<(Backend, String)> = Vec::new();
    for backend in order {
        match select_device(backend, desired, minimum_channels, jack_ports.as_deref()) {
            Ok(value) => {
                selected = Some(value);
                break;
            }
            Err(error) if desired.device_id.is_some() || minimum_channels > 1 => {
                return Err(error);
            }
            Err(error) => attempts.push((backend, error.to_string())),
        }
    }
    let requested_error = attempts
        .iter()
        .find(|(backend, _)| *backend == desired.backend_preference)
        .map(|(_, error)| error.clone());
    let native_reason = fallback_reason.clone();
    // A selected fallback keeps the requested route's cause on the driver,
    // so the UI can show the fallback and refuse to reuse it as if it were
    // the requested route.
    let fallback_reason = fallback_reason.or(requested_error);
    let failure = |message: String| match &fallback_reason {
        Some(reason) => format!(
            "{:?} unavailable ({reason}). {message}",
            desired.backend_preference
        ),
        None => message,
    };
    let (device, stream_config, mut info, card) = selected.ok_or_else(|| {
        DriverError::NoDevice(route_failure_message(
            desired.backend_preference,
            native_reason.as_deref(),
            &attempts,
        ))
    })?;
    let opened_id = device.id().ok();
    let jack_before = if info.backend == "Jack" {
        jack_graph
            .or_else(JackGraph::open)
            .map(|graph| graph.stream_clients(std::process::id(), false))
    } else {
        None
    };
    let channels = usize::from(info.channels);
    // Multi-core rendering only with real-time workers (see `parallel`).
    processor.set_render_pool(crate::parallel::RenderPool::start(
        crate::parallel::playback_workers(),
        true,
    ));
    let render_workers = processor.render_workers();
    let audio_telemetry = Arc::clone(processor.telemetry());
    #[cfg(feature = "test-gates")]
    crate::media::test_gates::install_pending_output_capture(&audio_telemetry);
    let error_telemetry = Arc::clone(processor.telemetry());
    let telemetry = Arc::clone(processor.telemetry());
    let sample_rate = info.sample_rate;
    let pulse_period = (info.backend == "PulseAudio").then(|| {
        Arc::new(AtomicU32::new(
            info.requested_fixed_buffer_frames.unwrap_or(0),
        ))
    });
    let pulse_period_in_callback = pulse_period.clone();
    let mut xruns = if pulse_period.is_some() {
        crate::health::XrunDetector::for_pulse()
    } else {
        crate::health::XrunDetector::default()
    };
    let callback_tid = Arc::new(AtomicI32::new(0));
    let tid_in_callback = Arc::clone(&callback_tid);
    let mut first_callback = true;
    // Error handler runs outside the realtime render body.
    let stream = device
        .build_output_stream(
            stream_config,
            move |data: &mut [f32], info| {
                let timestamp = info.timestamp();
                let predicted = timestamp
                    .playback
                    .saturating_duration_since(timestamp.callback)
                    .as_micros()
                    .min(2_000_000) as u64;
                audio_telemetry
                    .predicted_playback_delay_us
                    .store(predicted, Ordering::Relaxed);
                // One bounded, nonblocking Linux gettid call per stream lifetime.
                if tid_in_callback.load(Ordering::Relaxed) == 0 {
                    tid_in_callback.store(realtime::current_kernel_tid(), Ordering::Release);
                }
                let frames = (data.len() / channels.max(1)) as u32;
                let health = &audio_telemetry.health;
                let now_ns = crate::health::monotonic_ns();
                startup.on_callback(&mut first_callback, now_ns);
                if let Some(period) = &pulse_period_in_callback {
                    xruns.set_minimum_frames(period.load(Ordering::Relaxed));
                }
                let missed = xruns.on_callback(now_ns, frames, sample_rate);
                if missed > 0 {
                    health.timing_gaps.fetch_add(missed, Ordering::Relaxed);
                    health.xruns.fetch_add(missed, Ordering::Relaxed);
                }
                #[cfg(feature = "rt-guard")]
                assert_no_alloc::assert_no_alloc(|| {
                    health.guarded_process(&mut processor, data, channels)
                });
                #[cfg(not(feature = "rt-guard"))]
                health.guarded_process(&mut processor, data, channels);
                #[cfg(feature = "test-gates")]
                crate::media::test_gates::maybe_capture_output(
                    &audio_telemetry,
                    data,
                    processor.playing(),
                );
            },
            // Runs on a backend thread, never the render callback. The
            // UI reads the counters and shows the message.
            move |err| {
                error_telemetry.health.record_cpal_error(&err);
                eprintln!("Audio stream error: {err}");
            },
            None,
        )
        .map_err(|error| {
            if info.backend == "Alsa" && error.kind() == cpal::ErrorKind::DeviceBusy {
                let id = info.device_id.parse().ok();
                return DriverError::Cpal(failure(report_alsa_busy(id.as_ref(), &info.device)));
            }
            DriverError::Cpal(failure(format!(
                "Open {} output {} at {} Hz: {error}",
                info.backend, info.device_id, info.sample_rate
            )))
        })?;
    let negotiated_period = stream.buffer_size().ok().filter(|frames| *frames > 0);
    info.negotiated_buffer_frames = negotiated_period;
    if let (Some(period), Some(frames)) = (&pulse_period, negotiated_period) {
        period.store(frames, Ordering::Relaxed);
    }
    if needs.workload > 0 {
        let frames = info.spatial_buffer_frames(negotiated_period, 0);
        info.check_spatial_workload(needs.workload, frames)
            .map_err(|error| DriverError::UnsupportedConfig(failure(error.to_string())))?;
    }
    stream.play().map_err(|error| {
        DriverError::Cpal(failure(format!(
            "Start {} output {}: {error}",
            info.backend, info.device_id
        )))
    })?;
    if let Some(expected) = &desired.device_id
        && !opened_id
            .as_ref()
            .is_some_and(|raw| opened_device_matches(raw, expected))
    {
        return Err(DriverError::NoDevice(format!(
            "The selected output changed while opening {expected}"
        )));
    }
    info.jack_route = jack_before
        .as_ref()
        .and_then(|before| JackRoute::opened(before, false, channels));
    if info.backend == "Jack"
        && let Some(expected) = &jack_ports
        && !expected.is_empty()
        && !info
            .jack_route
            .as_ref()
            .is_some_and(|route| route.matches_system_ports(&expected[..channels]))
    {
        return Err(DriverError::NoDevice(
            "The JACK playback ports changed or did not match their channel numbers".into(),
        ));
    }
    // Control-thread operation only. Never performs D-Bus or priority syscalls
    // from the real-time audio callback.
    let mut tid = 0;
    for _ in 0..30 {
        tid = callback_tid.load(Ordering::Acquire);
        if tid > 0 {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    info.rt_scheduling = if info.backend == "Jack" {
        // PipeWire/JACK manages its own real-time callback policy.
        process::limits::note_realtime(tid);
        realtime::query_thread_scheduler(tid)
    } else if desired.promote_realtime {
        realtime::request_realtime_for_tid(tid, realtime::DEFAULT_RT_PRIORITY)
    } else {
        realtime::query_thread_scheduler(tid)
    };
    info.render_workers = render_workers;
    let output = LocalOutput {
        stream,
        _card: card,
    };
    // The freshly opened engine is stopped. Check the first measured
    // callback before returning it to a caller that can start playback.
    if needs.workload > 0 {
        let observed = telemetry.health.last_buffer_frames.load(Ordering::Relaxed);
        let frames = info.spatial_buffer_frames(output.buffer_frames(), observed);
        info.check_spatial_workload(needs.workload, frames)
            .map_err(|error| DriverError::UnsupportedConfig(failure(error.to_string())))?;
    }
    Ok(OpenedOutput {
        output,
        jack_before: jack_before.filter(|_| info.jack_route.is_none()),
        info,
        fallback_reason,
    })
}

/// Read the JACK server's rate without starting a server.
pub fn jack_sample_rate() -> Option<u32> {
    jack_rate_and_graph().map(|(rate, _)| rate)
}

/// The JACK server's rate, and the graph it was read from. Without the control
/// process there is a rate only.
pub fn jack_rate_and_graph() -> Option<(u32, Option<JackGraph>)> {
    #[cfg(feature = "test-gates")]
    if let Some(rate) = crate::media::test_gates::next_test_jack_sample_rate() {
        return Some((rate, None));
    }
    if devices::has_jack_control() {
        let graph = JackGraph::open()?;
        return Some((graph.sample_rate, Some(graph)));
    }
    let host = cpal::host_from_id(cpal::HostId::Jack).ok()?;
    let rate = host
        .default_output_device()?
        .default_output_config()
        .ok()?
        .sample_rate();
    Some((rate, None))
}

/// The message for an ALSA output that was busy when it was opened.
fn report_alsa_busy(id: Option<&cpal::DeviceId>, name: &str) -> String {
    let message = crate::alsa_reserve::busy(id, name).to_string();
    eprintln!(
        "ALSA output busy: {}: {message}",
        id.map_or(name, cpal::DeviceId::id)
    );
    message
}

/// The detail of one backend attempt without repeating the backend name.
fn attempt_detail(backend: Backend, error: &str) -> &str {
    error
        .strip_prefix(&format!("{backend:?}: "))
        .unwrap_or(error)
}

/// Why the requested backend did not open, in its own words. Other backends
/// are labelled attempts so their remedies can never be mistaken for the
/// requested route's.
fn route_failure_message(
    requested: Backend,
    fallback_reason: Option<&str>,
    attempts: &[(Backend, String)],
) -> String {
    let requested_attempt = attempts.iter().find(|(backend, _)| *backend == requested);
    let mut message = format!("{requested:?} output unavailable");
    match (fallback_reason, requested_attempt) {
        (Some(reason), Some((backend, error))) => {
            message.push_str(&format!(": {reason} ({})", attempt_detail(*backend, error)))
        }
        (Some(reason), None) => message.push_str(&format!(": {reason}")),
        (None, Some((backend, error))) => {
            message.push_str(&format!(": {}", attempt_detail(*backend, error)))
        }
        (None, None) => message.push_str(": no route was attempted"),
    }
    for (backend, error) in attempts.iter().filter(|(backend, _)| *backend != requested) {
        message.push_str(&format!(
            ". fallback {backend:?}: {}",
            attempt_detail(*backend, error)
        ));
    }
    message
}

/// An opened route's settings, plus the card held for direct ALSA.
type Selected = (
    Device,
    StreamConfig,
    DriverInfo,
    Option<Arc<CardReservation>>,
);

fn select_device(
    backend: Backend,
    desired: &DriverConfig,
    minimum_channels: usize,
    jack_ports: Option<&[String]>,
) -> Result<Selected, DriverError> {
    let host_id = host_id(backend);
    if !cpal::available_hosts().contains(&host_id) {
        return Err(DriverError::NoDevice(format!(
            "{backend:?} backend is not available"
        )));
    }
    let host = cpal::host_from_id(host_id)
        .map_err(|e| DriverError::NoDevice(format!("{backend:?}: {e}")))?;
    // No ALSA card is queried or opened before it passes the rule.
    let mut cards = Cards::default();
    let mut card = None;
    let devices = if let Some(wanted) = &desired.device_id {
        if wanted.host() != host_id {
            return Err(DriverError::NoDevice(format!(
                "The selected output {wanted} belongs to another driver"
            )));
        }
        // Before anything opens its PCM.
        card = cards.reserve(wanted).map_err(|refusal| {
            eprintln!("ALSA card left alone: {}: {refusal}", wanted.id());
            DriverError::NoDevice(refusal.to_string())
        })?;
        let device = match (host_id, wanted.id()) {
            (cpal::HostId::Alsa, "default") | (cpal::HostId::Jack, "output") => {
                host.default_output_device()
            }
            (cpal::HostId::Jack, _) => None,
            _ => devices_for_direction(&host, false)
                .into_iter()
                .find_map(|(choice, device)| (choice.id == *wanted).then_some(device)),
        };
        vec![device.ok_or_else(|| DriverError::NoDevice(format!("The selected audio output {wanted} is unavailable. Reconnect it or choose another output in Settings.")))?]
    } else {
        // Default output first; then any others for an unpinned route.
        let mut others = Vec::new();
        if backend != Backend::Jack {
            others.extend(
                host.output_devices()
                    .map_err(|e| DriverError::Cpal(format!("enumerate devices: {e}")))?,
            );
        }
        // Only the rest is ranked. A PulseAudio sink keeps its own name when it
        // is the default, so ranking it too could put another sink first.
        devices::sort_output_devices(host_id, &mut others);
        host.default_output_device()
            .into_iter()
            .chain(others)
            .collect()
    };

    if backend == Backend::Jack && devices.is_empty() {
        return Err(DriverError::NoDevice(
            "Check the JACK server and restart audio.".into(),
        ));
    }
    let mut last_error = format!(
        "{backend:?}: no matching f32 output at {} Hz",
        desired.sample_rate
    );
    let mut refused = None;
    let outputs = permitted(
        devices,
        |device| device.id().ok().and_then(|id| device_key(&id)),
        |id| cards.reserve(id),
    );
    let chosen = desired.device_id.is_some();
    for next in outputs {
        let (device, reservation) = match next {
            Ok(value) => value,
            Err(refusal) => {
                refused.get_or_insert_with(|| refusal.to_string());
                continue;
            }
        };
        if !chosen {
            card = reservation.flatten();
        }
        let name = device.to_string();
        if let Some(filter) = &desired.device_name_contains
            && !name.to_lowercase().contains(&filter.to_lowercase())
        {
            continue;
        }
        let selected_id = device.id().ok().and_then(|id| device_key(&id));
        let ranges = match device.supported_output_configs() {
            Ok(ranges) => ranges,
            Err(e) => {
                last_error = if backend == Backend::Alsa && e.kind() == cpal::ErrorKind::DeviceBusy
                {
                    report_alsa_busy(selected_id.as_ref(), &name)
                } else {
                    format!("{backend:?}/{name}: {e}")
                };
                continue;
            }
        };
        let mut compatible = ranges
            .filter(|config| {
                config.sample_format() == SampleFormat::F32
                    && config.min_sample_rate() <= desired.sample_rate
                    && config.max_sample_rate() >= desired.sample_rate
            })
            .collect::<Vec<_>>();
        let offered = compatible
            .iter()
            .map(|config| usize::from(config.channels()))
            .max()
            .unwrap_or(0);
        if compatible.is_empty()
            && backend == Backend::Alsa
            && let Some(id) = &desired.device_id
        {
            let remedy = if id.id().starts_with("hw:") {
                "Choose the matching plughw output in Settings or change the rate."
            } else {
                "Change the rate or select a compatible output in Settings."
            };
            return Err(DriverError::UnsupportedConfig(format!(
                "{id} offers no float output at {} Hz. {remedy}",
                desired.sample_rate
            )));
        }
        let physical_limit = match backend {
            Backend::Jack => jack_ports
                .filter(|ports| !ports.is_empty())
                .map(<[String]>::len),
            Backend::Alsa => selected_id
                .as_ref()
                .filter(|id| id.id() != "default")
                .and_then(|id| alsa_channel_limit(&host, id, false, desired.sample_rate, offered)),
            Backend::PulseAudio | Backend::PipeWire => None,
        };
        let width_limit = physical_limit.unwrap_or(offered);

        compatible.retain(|config| {
            let count = usize::from(config.channels());
            count >= minimum_channels
                && count <= width_limit
                && (physical_limit.is_some() || minimum_channels == 1)
        });
        if physical_limit.is_some_and(|width| width > 2) {
            compatible.sort_by_key(|config| std::cmp::Reverse(config.channels()));
        } else {
            compatible.sort_by_key(|config| config.channels().abs_diff(2));
        }
        let Some(selected) = compatible.into_iter().next() else {
            last_error = format!(
                "{backend:?}/{name}: cannot open at least {minimum_channels} output channels at {} Hz",
                desired.sample_rate
            );
            continue;
        };
        let buffer_frames = if backend == Backend::PulseAudio {
            pulse_output_period(desired.buffer_frames, desired.sample_rate)
        } else {
            desired.buffer_frames
        };
        let fixed = match (backend, selected.buffer_size()) {
            // Diagnostic only. Some PulseAudio servers stall after the very
            // first write when using short fixed-period adjust_latency.
            (Backend::PulseAudio, _)
                if std::env::var_os("RUSTIE_PULSE_DEFAULT_BUFFER").is_some() =>
            {
                None
            }
            // JACK quantum is server controlled; PulseAudio can honor a fixed period.
            // Using Pulse's default buffer silently requests very large prebuffering
            // and produced ~2 seconds of audible delay on the initial Linux test workstation.
            (Backend::Jack, _) => None,
            (_, SupportedBufferSize::Range { min, max })
                if buffer_frames >= *min && buffer_frames <= *max =>
            {
                Some(buffer_frames)
            }
            _ => None,
        };
        let buffer_selection = match (backend, selected.buffer_size(), fixed) {
            (_, _, Some(_)) => BufferSelection::Fixed,
            // JACK, the server default and the diagnostic override are
            // deliberately server-managed.
            (Backend::Jack, _, _) => BufferSelection::ServerManaged,
            (Backend::PulseAudio, _, _)
                if std::env::var_os("RUSTIE_PULSE_DEFAULT_BUFFER").is_some() =>
            {
                BufferSelection::ServerManaged
            }
            (_, SupportedBufferSize::Range { min, max }, _) => BufferSelection::Unsupported {
                requested: buffer_frames,
                min: *min,
                max: *max,
            },
            (_, SupportedBufferSize::Unknown, _) => BufferSelection::Unknown,
        };
        let mut config = selected.with_sample_rate(desired.sample_rate).config();
        if let Some(frames) = fixed {
            config.buffer_size = cpal::BufferSize::Fixed(frames);
        }
        let jack_buffer_frames_at_open = match (backend, selected.buffer_size()) {
            (Backend::Jack, SupportedBufferSize::Range { min, max }) if min == max && *min > 0 => {
                Some(*min)
            }
            _ => None,
        };
        let info = DriverInfo {
            backend: format!("{backend:?}"),
            device: name,
            device_id: selected_id.map(|id| id.to_string()).unwrap_or_default(),
            sample_rate: config.sample_rate,
            channels: config.channels,
            physical_output_channels: if physical_limit.is_some() {
                config.channels
            } else {
                0
            },
            requested_fixed_buffer_frames: fixed,
            buffer_selection,
            negotiated_buffer_frames: None,
            jack_buffer_frames_at_open,
            jack_route: None,
            rt_scheduling: PriorityStatus::Unavailable,
            render_workers: 0,
        };
        return Ok((device, config, info, card));
    }
    // A card left alone says more than what the other outputs could not do.
    Err(match refused {
        Some(refusal) => DriverError::NoDevice(refusal),
        None => DriverError::UnsupportedConfig(last_error),
    })
}

/// The outputs that may be queried, each with the claim on its card.
fn permitted<D, C, E>(
    devices: Vec<D>,
    id: impl Fn(&D) -> Option<cpal::DeviceId>,
    mut rule: impl FnMut(&cpal::DeviceId) -> Result<C, E>,
) -> impl Iterator<Item = Result<(D, Option<C>), E>> {
    devices.into_iter().map(move |device| match id(&device) {
        Some(id) => rule(&id).map(|claim| (device, Some(claim))),
        None => Ok((device, None)),
    })
}

/// CPAL targets a two-period PulseAudio queue. At 44.1 kHz, a 32-frame
/// request leaves just 1.45 ms in total. AIR playback also lost samples
/// intermittently at 128 frames. Use the existing 48 kHz floor here too.
/// Larger user requests and untested high rates keep their original periods.
fn pulse_output_period(requested: u32, rate: u32) -> u32 {
    if matches!(rate, 44_100 | 48_000) {
        requested.max(PULSE_MINIMUM_PERIOD)
    } else {
        requested
    }
}

const PULSE_MINIMUM_PERIOD: u32 = 256;
const _: () = assert!(
    PULSE_MINIMUM_PERIOD as usize
        <= crate::live_plugin::SHARED_LIVE_DELAY_BLOCKS * crate::live_plugin::LIVE_BLOCK
);

fn host_id(backend: Backend) -> cpal::HostId {
    match backend {
        Backend::Jack => cpal::HostId::Jack,
        Backend::Alsa => cpal::HostId::Alsa,
        Backend::PulseAudio => cpal::HostId::PulseAudio,
        Backend::PipeWire => unreachable!("native PipeWire does not use CPAL"),
    }
}

pub fn output_devices(backend: Backend) -> Vec<DeviceChoice> {
    let host_id = host_id(backend);
    let Ok(host) = cpal::host_from_id(host_id) else {
        return Vec::new();
    };
    let mut choices: Vec<_> = devices_for_direction(&host, false)
        .into_iter()
        .map(|(choice, _)| choice)
        .collect();
    devices::sort_output_choices(host_id, &mut choices);
    choices
}

pub fn enumerate_device_names() -> Vec<(String, String)> {
    let mut outputs = Vec::new();
    for backend in [Backend::Jack, Backend::PulseAudio, Backend::Alsa] {
        let host_id = host_id(backend);
        if let Ok(host) = cpal::host_from_id(host_id)
            && let Ok(devices) = host.output_devices()
        {
            for device in devices {
                outputs.push((format!("{backend:?}"), device.to_string()));
            }
        }
    }
    outputs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[global_allocator]
    static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

    #[test]
    #[ignore = "requires isolated unavailable JACK and Pulse servers and ALSA null"]
    fn h02_failed_fallback_preserves_requested_backend_and_reason() {
        let config_path = std::env::var("ALSA_CONFIG_PATH").unwrap();
        assert_eq!(
            std::fs::read_to_string(config_path).unwrap().trim(),
            "pcm.!default { type null }"
        );
        assert!(
            std::env::var("JACK_DEFAULT_SERVER")
                .unwrap()
                .starts_with("h02-no-live-")
        );
        assert!(
            std::env::var("PULSE_SERVER")
                .unwrap()
                .ends_with("/unavailable")
        );
        let mut builder = crate::graph::GraphBuilder::new(48_000);
        builder.add_node(crate::graph::NodeSpec::master(1));
        let config = DriverConfig {
            backend_preference: Backend::Jack,
            device_name_contains: Some("absent-output-h02".into()),
            promote_realtime: false,
            ..DriverConfig::default()
        };
        let Err(requested) = select_device(Backend::Jack, &config, 1, None) else {
            panic!("isolated JACK must fail discovery");
        };
        let error = AudioDriver::start(builder.build().unwrap(), &config)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("Jack") && error.contains(&requested.to_string()),
            "{error}"
        );
        assert!(error.contains("Alsa"), "{error}");
    }

    /// UX18-01: a failed request must lead with the requested backend's own
    /// reason. Another backend's remedy ("Check the JACK server…") can only
    /// appear as a labelled fallback attempt, never as the headline.
    #[test]
    #[ignore = "requires isolated unavailable JACK and Pulse servers and ALSA null"]
    fn ux18_total_failure_keeps_the_requested_backend_message_first() {
        let config_path = std::env::var("ALSA_CONFIG_PATH").unwrap();
        assert_eq!(
            std::fs::read_to_string(config_path).unwrap().trim(),
            "pcm.!default { type null }"
        );
        assert!(
            std::env::var("JACK_DEFAULT_SERVER")
                .unwrap()
                .starts_with("ux18-no-live-")
        );
        assert!(
            std::env::var("PULSE_SERVER")
                .unwrap()
                .contains("ux18-no-pulse")
        );
        let graph = || {
            let mut builder = crate::graph::GraphBuilder::new(48_000);
            builder.add_node(crate::graph::NodeSpec::master(1));
            builder.build().unwrap()
        };
        for requested in [Backend::Alsa, Backend::Jack, Backend::PulseAudio] {
            let config = DriverConfig {
                backend_preference: requested,
                device_name_contains: Some("absent-output-ux18".into()),
                promote_realtime: false,
                ..DriverConfig::default()
            };
            let error = AudioDriver::start(graph(), &config)
                .err()
                .unwrap()
                .to_string();
            assert!(
                error.starts_with(&format!("{requested:?} output unavailable")),
                "the requested route must lead for {requested:?}: {error}"
            );
            assert!(
                !error.contains("no supported audio output: Check the JACK server"),
                "JACK's remedy must not stand in for another backend: {error}"
            );
            for fallback in [Backend::Alsa, Backend::Jack, Backend::PulseAudio] {
                if fallback != requested && !error.contains(&format!("fallback {fallback:?}")) {
                    panic!("{fallback:?} must be labelled as a fallback in: {error}");
                }
            }
        }
    }

    #[test]
    fn ux18_route_failure_names_the_requested_backend_and_labels_the_others() {
        let attempts = vec![
            (
                Backend::Alsa,
                "Alsa: no matching f32 output at 48000 Hz".to_string(),
            ),
            (
                Backend::PulseAudio,
                "PulseAudio: connection refused".to_string(),
            ),
            (
                Backend::Jack,
                "Check the JACK server and restart audio.".to_string(),
            ),
        ];
        let alsa = route_failure_message(Backend::Alsa, None, &attempts);
        assert_eq!(
            alsa,
            "Alsa output unavailable: no matching f32 output at 48000 Hz. \
             fallback PulseAudio: connection refused. \
             fallback Jack: Check the JACK server and restart audio."
        );
        let jack = route_failure_message(Backend::Jack, None, &attempts);
        assert!(jack.starts_with("Jack output unavailable: Check the JACK server"));
        assert!(jack.contains("fallback Alsa: no matching f32 output"));
        // The native PipeWire reason leads when that backend never ran.
        let pipewire = route_failure_message(
            Backend::PipeWire,
            Some("this build has no native PipeWire support"),
            &attempts,
        );
        assert!(
            pipewire.starts_with(
                "PipeWire output unavailable: this build has no native PipeWire support"
            )
        );
        assert!(pipewire.contains("fallback Jack: Check the JACK server"));
        // A missing requested attempt is said plainly, never replaced by the
        // last backend's message.
        let missing = route_failure_message(Backend::PulseAudio, None, &attempts[..1]);
        assert_eq!(
            missing,
            "PulseAudio output unavailable: no route was attempted. \
             fallback Alsa: no matching f32 output at 48000 Hz"
        );
    }

    /// UX18-01: a fallback that opens must keep the requested route's cause,
    /// so the UI can show it and refuse to reuse the fallback as if it were
    /// the requested route.
    #[test]
    #[ignore = "requires isolated unavailable JACK and Pulse servers and ALSA null"]
    fn ux18_open_fallback_keeps_the_requested_reason() {
        let config_path = std::env::var("ALSA_CONFIG_PATH").unwrap();
        assert_eq!(
            std::fs::read_to_string(config_path).unwrap().trim(),
            "pcm.!default { type null }"
        );
        assert!(
            std::env::var("JACK_DEFAULT_SERVER")
                .unwrap()
                .starts_with("ux18-no-live-")
        );
        assert!(
            std::env::var("PULSE_SERVER")
                .unwrap()
                .contains("ux18-no-pulse")
        );
        let mut builder = crate::graph::GraphBuilder::new(48_000);
        builder.add_node(crate::graph::NodeSpec::master(1));
        let config = DriverConfig {
            backend_preference: Backend::PulseAudio,
            promote_realtime: false,
            ..DriverConfig::default()
        };
        let driver = AudioDriver::start(builder.build().unwrap(), &config)
            .expect("the private ALSA null fallback must open");
        assert_eq!(driver.info().backend, "Alsa");
        let reason = driver
            .fallback_reason()
            .expect("a selected fallback keeps the requested reason");
        assert!(reason.contains("PulseAudio"), "{reason}");
    }

    /// What Rusty does with an ALSA name, chosen or not.
    fn open_by_name(name: Option<&str>) -> Result<String, String> {
        assert_eq!(std::env::var("RUSTY_PRIVATE_NAMES").as_deref(), Ok("1"));
        let desired = DriverConfig {
            backend_preference: Backend::Alsa,
            device_id: name.map(|name| cpal::DeviceId::new(cpal::HostId::Alsa, name)),
            ..DriverConfig::default()
        };
        select_device(Backend::Alsa, &desired, 1, None)
            .map(|(_, _, info, _)| info.device_id)
            .map_err(|error| error.to_string())
    }

    /// `lavrate` and `upmix` open card 95 past the sound server that lists it.
    #[test]
    #[ignore = "requires scripts/test-alsa-reservation.sh: private server, ALSA configuration and card list"]
    fn private_name_without_a_card_is_left_to_the_server() {
        for name in ["lavrate", "upmix", "sysdefault"] {
            let refusal = open_by_name(Some(name)).expect_err(name);
            assert!(
                refusal.contains(&format!(
                    "rusty cannot tell whether {name} reaches a card in use, so it left it alone. \
                     choose pulseaudio in OUTPUT."
                )),
                "{refusal}"
            );
        }
        let opened = open_by_name(None);
        assert!(opened.is_err(), "nobody chose {opened:?}");
    }

    #[test]
    #[ignore = "requires scripts/test-alsa-reservation.sh: private ALSA configuration and card list"]
    fn private_name_without_a_card_plays_while_every_card_is_free() {
        for name in ["lavrate", "upmix", "sysdefault"] {
            assert_eq!(open_by_name(Some(name)), Ok(format!("alsa:{name}")));
        }
    }

    /// Without a sound server `default` mixes with whoever else plays. It
    /// still takes no card from a server that cannot be reached.
    #[test]
    #[ignore = "requires scripts/test-alsa-reservation.sh: private card list"]
    fn private_name_default_shares_with_programs_and_not_with_a_server() {
        assert_eq!(std::env::var("RUSTY_PRIVATE_NAMES").as_deref(), Ok("1"));
        let server = std::env::var("RUSTY_PRIVATE_PULSE_PID").unwrap();
        let card = "/proc/asound/card95/pcm0p/sub0/status";
        let default = cpal::DeviceId::new(cpal::HostId::Alsa, "default");
        let held_by = |owner: &str| {
            let status = format!("state: RUNNING\nowner_pid   : {owner}\n");
            std::fs::write(card, status).unwrap();
            crate::alsa_reserve::reserve(&default).map(|_| ())
        };
        let program = held_by("1");
        let sound_server = held_by(&server);
        std::fs::write(card, "closed\n").unwrap();
        assert!(program.is_ok(), "{program:?}");
        assert!(sound_server.is_err(), "default takes the server's card");
    }

    #[test]
    fn an_output_nobody_chose_takes_no_used_card() {
        let alsa = |id: &str| cpal::DeviceId::new(cpal::HostId::Alsa, id);
        let devices = vec!["default", "hw:CARD=A6,DEV=0", "hw:CARD=PCH,DEV=0"];
        let queried = permitted(
            devices,
            |name| Some(alsa(name)),
            |id| (!id.id().contains("CARD=A6")).then_some(()).ok_or("used"),
        )
        .filter_map(Result::ok)
        .map(|(name, _)| name)
        .collect::<Vec<_>>();
        assert_eq!(queried, ["default", "hw:CARD=PCH,DEV=0"]);
    }

    #[test]
    fn pulse_output_period_protects_short_air_requests_at_44k1() {
        for requested in [32, 64, 128, 256, 512, 1024, 2048] {
            assert_eq!(pulse_output_period(requested, 44_100), requested.max(256));
        }
    }

    #[test]
    fn pulse_output_period_preserves_48_khz_and_high_rate_policy() {
        assert_eq!(pulse_output_period(32, 48_000), 256);
        assert_eq!(pulse_output_period(128, 48_000), 256);
        assert_eq!(pulse_output_period(1024, 48_000), 1024);
        for rate in [88_200, 96_000] {
            assert_eq!(pulse_output_period(128, rate), 128);
        }
    }

    #[test]
    fn convolution_admission_uses_the_selected_route_and_observed_callback() {
        let mut info = DriverInfo {
            backend: "Jack".into(),
            device: String::new(),
            device_id: String::new(),
            sample_rate: 96_000,
            channels: 2,
            physical_output_channels: 2,
            requested_fixed_buffer_frames: None,
            buffer_selection: BufferSelection::ServerManaged,
            negotiated_buffer_frames: None,
            jack_buffer_frames_at_open: Some(32),
            jack_route: None,
            rt_scheduling: PriorityStatus::Unavailable,
            render_workers: 0,
        };
        let check = |info: &DriverInfo, workload, negotiated, observed| {
            info.check_spatial_workload(workload, info.spatial_buffer_frames(negotiated, observed))
        };
        assert!(check(&info, 192_000, None, 0).is_ok());
        let error = check(&info, 250_000, Some(32), 0).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Jack playback budget at 32 frames")
        );
        assert!(check(&info, 192_000, Some(32), 16).is_err());
        assert!(check(&info, 0, Some(32), 16).is_ok());

        info.backend = "PulseAudio".into();
        info.jack_buffer_frames_at_open = None;
        assert!(check(&info, 250_000, None, 512).is_err());
        info.requested_fixed_buffer_frames = Some(512);
        assert!(check(&info, 250_000, Some(32), 0).is_err());
        assert!(check(&info, 250_000, Some(512), 0).is_ok());
        assert!(check(&info, 250_000, Some(512), 32).is_err());
    }

    #[test]
    #[ignore = "requires an isolated ALSA null default PCM"]
    fn convolution_admission_checks_the_opened_alsa_period() {
        let path = std::env::var_os("ALSA_CONFIG_PATH").expect("isolated ALSA config required");
        let config_text = std::fs::read_to_string(path).unwrap();
        assert_eq!(config_text.trim(), "pcm.!default { type null }");
        let graph = || {
            let mut effect = daw_core::BuiltinEffect::new(daw_core::BuiltinEffectKind::Convolution);
            effect.spatial.response = daw_core::spatial_fx::ImpulseResponse::Factory(
                daw_core::spatial_fx::FactoryIr::Hall,
            );
            let mut master = crate::graph::NodeSpec::master(1);
            master.effects = crate::effects::EffectRack::prepare(&[effect.clone(), effect], 96_000);
            let mut builder = crate::graph::GraphBuilder::new(96_000);
            builder.add_node(master);
            let graph = builder.build().unwrap();
            assert_eq!(graph.spatial_workload_frames(), 384_000);
            graph
        };
        let mut config = DriverConfig {
            buffer_frames: 32,
            sample_rate: 96_000,
            promote_realtime: false,
            device_id: Some(cpal::DeviceId::new(cpal::HostId::Alsa, "default")),
            ..DriverConfig::default()
        };
        let error = AudioDriver::start(graph(), &config).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("Alsa playback budget at 32 frames"),
            "{error}"
        );
        config.buffer_frames = 128;
        let driver = AudioDriver::start(graph(), &config).unwrap();
        assert_eq!(driver.spatial_buffer_frames(), 128);
    }

    #[test]
    #[ignore = "requires an isolated ALSA config with stable_092 and null default PCMs"]
    fn private_alsa_explicit_output_opens_by_id_and_never_uses_the_default_on_loss() {
        let config_path = std::env::var("ALSA_CONFIG_PATH").expect("isolated ALSA config required");
        assert!(config_path.contains("rusty-092-alsa"));
        let graph = || {
            let mut builder = crate::graph::GraphBuilder::new(48_000);
            builder.add_node(crate::graph::NodeSpec::master(1));
            builder.build().unwrap()
        };
        let id = cpal::DeviceId::new(cpal::HostId::Alsa, "stable_092");
        let config = DriverConfig {
            device_id: Some(id.clone()),
            // The null PCM accepts a 1024-frame period for this format.
            buffer_frames: 1024,
            promote_realtime: false,
            ..DriverConfig::default()
        };
        let driver = AudioDriver::start(graph(), &config).expect("named virtual PCM must open");
        assert_eq!(driver.info().device_id, id.to_string());
        drop(driver);
        let stale = DriverConfig {
            device_id: Some(cpal::DeviceId::new(cpal::HostId::Alsa, "removed_092")),
            ..config
        };
        let error = AudioDriver::start(graph(), &stale)
            .err()
            .expect("missing explicit output must fail");
        assert!(error.to_string().contains("removed_092"));
        let reopened = DriverConfig {
            device_id: Some(id.clone()),
            ..stale
        };
        let driver =
            AudioDriver::start(graph(), &reopened).expect("available PCM must still reopen");
        assert_eq!(driver.info().device_id, id.to_string());
    }

    #[test]
    fn startup_timing_is_pending_then_retains_first_callback() {
        let timing = StartupTiming::new(1_000);
        assert_eq!(timing.elapsed(), None);
        timing.record_first_callback(1_250);
        timing.record_first_callback(9_000);
        assert_eq!(timing.elapsed(), Some(Duration::from_nanos(250)));
    }

    #[test]
    fn startup_timing_distinguishes_immediate_callback_from_pending() {
        let timing = StartupTiming::new(1_000);
        timing.record_first_callback(1_000);
        assert_eq!(timing.elapsed(), Some(Duration::ZERO));
    }

    #[test]
    fn startup_timing_callback_does_not_allocate() {
        let timing = StartupTiming::new(1_000);
        assert_no_alloc::assert_no_alloc(|| timing.record_first_callback(1_250));
        assert_eq!(timing.elapsed(), Some(Duration::from_nanos(250)));
    }
}
