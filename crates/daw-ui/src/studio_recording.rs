// SPDX-License-Identifier: GPL-3.0-or-later
// PulseAudio microphone capture. The capture sink enqueues frames for a
// separate WAV worker without disk access, locks, or allocations.
// All files are saved outside the application/repository under ~/Music.
use daw_core::model::RecordInputChannels;
use daw_engine::media::RecordingIndex;
use daw_engine::track_capture::{TrackCapture, TrackCaptureStatus};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};
use futures::executor::block_on;
use pulseaudio::protocol::{self as pulse, stream::StreamFlags};
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt, net::UnixStream};

struct ActiveRecording {
    input_stream: Option<PinnedCaptureStream>,
    #[cfg(feature = "native-pipewire")]
    native: Option<Arc<NativeTakeStatus>>,
    tap: Option<Arc<TrackCaptureStatus>>,
    timing: Option<RecordingPlan>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<Result<FinalizedRecording, String>>>,
    dropped: Arc<AtomicU64>,
    path: PathBuf,
    track_id: u64,
    start_frame: u64,
    arm_frame: u64,
    armed_ns: u64,
    clock: Arc<CaptureClock>,
    output_delay_frames: u64,
    calibration: Option<CalibratedTake>,
    preview: Arc<CapturePreview>,
    alignment: RecordingAlignment,
    progress_frames: u64,
    progress_at: std::time::Instant,
    /// Loop recording: the writer's closed passes and the one being written.
    passes: Option<Arc<LoopPasses>>,
}

#[cfg(feature = "native-pipewire")]
struct NativeTakeStatus {
    first_project_frame: AtomicU64,
    interrupted: AtomicBool,
}

#[cfg(feature = "native-pipewire")]
impl NativeTakeStatus {
    fn first_frame(&self) -> Option<u64> {
        let frame = self.first_project_frame.load(Ordering::Acquire);
        (frame != u64::MAX).then_some(frame)
    }
}

/// Predicted capture/playback geometry for one take. All values are estimates
/// derived from PulseAudio timing and CPAL output timestamps, never an acoustic round-trip
/// measurement. They are logged so alignment can be audited after a take.
#[derive(Debug, Clone, Copy, Default)]
struct RecordingAlignment {
    open_ms: u64,
    first_buffer_frames: u64,
    output_delay_frames: u64,
    arm_frame: u64,
}

impl RecordingAlignment {
    fn first_buffer_ms(self, rate: u32) -> f64 {
        self.first_buffer_frames as f64 * 1000.0 / rate as f64
    }
    fn output_delay_ms(self, rate: u32) -> f64 {
        self.output_delay_frames as f64 * 1000.0 / rate as f64
    }
}

fn ns_to_frames(ns: u64, rate: u32) -> u64 {
    ((u128::from(ns) * u128::from(rate)) / 1_000_000_000) as u64
}

/// Place frame zero of the take at the project frame the performer actually
/// heard when it was captured:
///   * `arm_frame` is the transport frame when capture was armed.
///   * the first accepted hardware buffer was captured `first_buffer_frames`
///     later, so that is where the WAV's first sample belongs.
///   * output already rendered but not yet audible is not part of the heard
///     timeline, so the predicted output delay is removed again.
fn aligned_start_frame(arm_frame: u64, first_buffer_frames: u64, output_delay_frames: u64) -> u64 {
    arm_frame
        .saturating_add(first_buffer_frames)
        .saturating_sub(output_delay_frames)
}

impl Drop for ActiveRecording {
    fn drop(&mut self) {
        self.clock.request_stop();
        self.clock.begin_teardown();
        self.input_stream.take();
        if let Some(tap) = &self.tap {
            tap.stop();
        }
        self.stop.store(true, Ordering::Release);
        // A transferred finalizer owns the workers; joining it here guarantees
        // teardown waits for every headed writer and finalized partial.
        self.preview.shutdown_finalization();
        if let Some(worker) = self.worker.take() { let _ = worker.join(); }
        for worker in self.preview.take_secondary_workers().into_iter().flatten() {
            let _ = worker.join();
        }
    }
}

const PREVIEW_BINS: usize = 2048;

/// One lane of a shared-stream multi-target recording. The primary lane is
/// held directly by `ActiveRecording`; every additional armed track lives
/// here so existing single-take struct literals and UI readers stay intact.
struct SecondaryTake {
    path: PathBuf,
    track_id: u64,
    worker: Option<std::thread::JoinHandle<Result<FinalizedRecording, String>>>,
    dropped: Arc<AtomicU64>,
    calibration: Option<CalibratedTake>,
    output_delay_frames: u64,
    arm_frame: u64,
}

/// Route snapshot retained for one explicit Record press during finalization.
#[derive(Clone)]
struct QueuedRecordIntent {
    context_generation: u64,
    cursor_frame: u64,
    /// Cursor translated into the saved project map that playback restarts on.
    resolved_cursor_frame: u64,
    /// Complete recording plan (seek, gate, count-in, punch/loop) resolved in
    /// that same saved-map coordinate system for priming and publication.
    plan: RecordingPlan,
    /// Monotonic revision of the plan inputs when this intent was captured.
    plan_revision: u64,
    sample_rate: u32,
    audio_reconfig_generation: u64,
    was_playing: bool,
    transport_revision: u64,
    view: View,
    playback_view: View,
    project_name: String,
    project_path: Option<PathBuf>,
    targets: Vec<QueuedCaptureTarget>,
}

#[derive(Clone)]
struct QueuedCaptureTarget {
    track_id: u64,
    track_name: String,
    source_id: cpal::DeviceId,
    source_saved_id: String,
    source_label: String,
    channels: InputChannelMap,
    jack_peers: Option<Vec<Vec<String>>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TransportRecordControl {
    icon: &'static str,
    on: bool,
    help: &'static str,
}

/// Explicit result of publishing one finalized take. Restart eligibility and
/// capture integrity never depend on transient UI error text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct PublicationOutcome {
    committed: bool,
    capture_clean: bool,
    restart_eligible: bool,
    warning: Option<String>,
}

impl PublicationOutcome {
    fn clean() -> Self {
        Self {
            committed: true,
            capture_clean: true,
            restart_eligible: true,
            warning: None,
        }
    }

    fn warning(message: String) -> Self {
        Self {
            committed: true,
            capture_clean: false,
            restart_eligible: false,
            warning: Some(message),
        }
    }

    fn failed() -> Self {
        Self::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptureFaultKind {
    Overflow,
    Discontinuity,
    DeviceFailure,
    Stalled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CaptureFaultMetrics {
    kind: CaptureFaultKind,
    captured_frames: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CaptureFaultPosition {
    metrics: CaptureFaultMetrics,
    wav_frames: u64,
    leading_padding: u64,
    project_frame: i64,
}

impl CaptureFaultPosition {
    fn from_lane(
        metrics: CaptureFaultMetrics,
        wav_frames: u64,
        origin_frame: i64,
    ) -> Self {
        let leading_padding = wav_frames.saturating_sub(metrics.captured_frames);
        let project_frame = origin_frame
            .saturating_add(i64::try_from(leading_padding).unwrap_or(i64::MAX))
            .saturating_add(i64::try_from(metrics.captured_frames).unwrap_or(i64::MAX));
        Self {
            metrics,
            wav_frames,
            leading_padding,
            project_frame,
        }
    }

    fn detail(self) -> String {
        format!(
            "captured frames: {}; WAV extent: {} frames; leading padding: {}; project position: frame {}",
            self.metrics.captured_frames,
            self.wav_frames,
            self.leading_padding,
            self.project_frame,
        )
    }

    fn cause_clause(self, target: &str) -> String {
        match self.metrics.kind {
            CaptureFaultKind::Overflow => format!("recording buffer overran on {target}"),
            CaptureFaultKind::Discontinuity => {
                format!("recording input stopped after an XRUN/discontinuity on {target}")
            }
            CaptureFaultKind::DeviceFailure => {
                format!("recording input device was lost or the capture backend failed on {target}")
            }
            CaptureFaultKind::Stalled => {
                format!("recording input stopped delivering audio on {target} (capture watchdog)")
            }
        }
    }

    fn message(self, target: &str, suffix: &str) -> String {
        format!(
            "{}; {}. {suffix}",
            self.cause_clause(target),
            self.detail(),
        )
    }
}

/// A loop take writes one WAV per pass, each placed at the same loop start.
/// Report cumulative capture/WAV extents separately from the pass number and
/// the current pass extent, and fold the project position back into the loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LoopCaptureFaultPosition {
    metrics: CaptureFaultMetrics,
    wav_frames: u64,
    leading_padding: u64,
    pass_number: u64,
    current_pass_frames: u64,
    pass_length: u64,
    project_frame: i64,
}

impl LoopCaptureFaultPosition {
    fn from_loop(
        metrics: CaptureFaultMetrics,
        pass_length: u64,
        wav_frames: u64,
        loop_start: i64,
    ) -> Self {
        let pass_length = pass_length.max(1);
        let leading_padding = wav_frames.saturating_sub(metrics.captured_frames);
        let pass_number = if wav_frames == 0 {
            1
        } else {
            (wav_frames - 1) / pass_length + 1
        };
        let current_pass_frames = wav_frames.saturating_sub((pass_number - 1) * pass_length);
        let project_frame = loop_start
            .saturating_add(i64::try_from(current_pass_frames).unwrap_or(i64::MAX));
        Self {
            metrics,
            wav_frames,
            leading_padding,
            pass_number,
            current_pass_frames,
            pass_length,
            project_frame,
        }
    }

    fn detail(self) -> String {
        format!(
            "captured frames: {}; WAV extent: {} frames; leading padding: {}; loop pass: {}; current-pass extent: {} frames; loop length: {} frames; folded project position: frame {}",
            self.metrics.captured_frames,
            self.wav_frames,
            self.leading_padding,
            self.pass_number,
            self.current_pass_frames,
            self.pass_length,
            self.project_frame,
        )
    }

    fn cause_clause(self, target: &str) -> String {
        match self.metrics.kind {
            CaptureFaultKind::Overflow => format!("recording buffer overran on {target}"),
            CaptureFaultKind::Discontinuity => {
                format!("recording input stopped after an XRUN/discontinuity on {target}")
            }
            CaptureFaultKind::DeviceFailure => {
                format!("recording input device was lost or the capture backend failed on {target}")
            }
            CaptureFaultKind::Stalled => {
                format!("recording input stopped delivering audio on {target} (capture watchdog)")
            }
        }
    }

    fn message(self, target: &str, suffix: &str) -> String {
        format!("{}; {}. {suffix}", self.cause_clause(target), self.detail())
    }
}

fn described_capture_fault(
    metrics: CaptureFaultMetrics,
    label: &str,
    wav_frames: u64,
    origin_frame: i64,
) -> String {
    CaptureFaultPosition::from_lane(metrics, wav_frames, origin_frame)
        .message(label, "kept the contiguous prefix; review the take before using it.")
}

struct FinalizerRecovery {
    slot: Arc<Mutex<Option<FinalizerWork>>>,
    sender: std::sync::mpsc::Sender<Result<FinalizedGroup, String>>,
}

type FinalizerSpawn = (
    std::sync::mpsc::Receiver<Result<FinalizedGroup, String>>,
    Option<std::thread::JoinHandle<()>>,
    Option<FinalizerRecovery>,
);

struct FinalizationChannel {
    generation: u64,
    receiver: std::sync::mpsc::Receiver<Result<FinalizedGroup, String>>,
    handle: Option<std::thread::JoinHandle<()>>,
    recovery: Option<FinalizerRecovery>,
}

struct FinalizedGroup {
    generation: u64,
    loader: MediaLoader,
    primary: FinalizedLaneOutcome,
    secondary: Vec<FinalizedLaneOutcome>,
    recovery_failure: bool,
}

enum FinalizedLaneOutcome {
    Ready {
        path: PathBuf,
        frames: u64,
        prepared: PreparedAudio,
    },
    Empty {
        path: PathBuf,
    },
    WriterFailed {
        path: PathBuf,
        error: String,
        partial_exists: bool,
    },
    PublishFailed {
        path: PathBuf,
        error: String,
        partial_exists: bool,
    },
    PrepareFailed {
        path: PathBuf,
        error: String,
    },
}

struct FinalizerPreparation {
    sample_rate: u32,
    loader: MediaLoader,
    primary_path: PathBuf,
    secondary_paths: Vec<PathBuf>,
}

struct FinalizerWork {
    generation: u64,
    clock: Arc<CaptureClock>,
    stream: Option<PinnedCaptureStream>,
    stream_teardown: Option<std::sync::mpsc::Receiver<()>>,
    stop: Arc<AtomicBool>,
    primary: Option<std::thread::JoinHandle<Result<FinalizedRecording, String>>>,
    secondary: Vec<Option<std::thread::JoinHandle<Result<FinalizedRecording, String>>>>,
    preparation: Option<FinalizerPreparation>,
    recovery_failure: bool,
}

#[cfg(test)]
type PublicationTestGate = Arc<(Mutex<bool>, std::sync::Condvar)>;

#[cfg(test)]
static TEST_PUBLICATION_GATE: Mutex<Option<(PathBuf, PublicationTestGate)>> =
    Mutex::new(None);
#[cfg(test)]
static TEST_PUBLICATION_GATE_SERIAL: Mutex<()> = Mutex::new(());

#[cfg(test)]
fn wait_test_publication_gate(path: &Path) {
    let gate = {
        let guard = TEST_PUBLICATION_GATE.lock().unwrap();
        guard
            .as_ref()
            .filter(|(target, _)| target == path)
            .map(|(_, gate)| Arc::clone(gate))
    };
    if let Some(gate) = gate {
        let (lock, cvar) = &*gate;
        let mut released = lock.lock().unwrap();
        while !*released {
            released = cvar.wait(released).unwrap();
        }
    }
}

fn prepare_finalized_lane(
    loader: &mut MediaLoader,
    sample_rate: u32,
    path: &Path,
    result: Result<FinalizedRecording, String>,
    group_mode: bool,
) -> FinalizedLaneOutcome {
    let partial = partial_path(path);
    #[cfg(test)]
    wait_test_publication_gate(path);
    match result {
        Err(error) => FinalizedLaneOutcome::WriterFailed {
            path: path.to_path_buf(),
            error,
            partial_exists: partial.exists(),
        },
        Ok(take) if take.frames() == 0 => {
            let _ = fs::remove_file(&partial);
            FinalizedLaneOutcome::Empty {
                path: path.to_path_buf(),
            }
        }
        Ok(take) => {
            let frames = take.frames();
            if group_mode {
                match fs::symlink_metadata(path) {
                    Ok(_) => {
                        return FinalizedLaneOutcome::PublishFailed {
                            path: path.to_path_buf(),
                            error: format!("destination already exists at {}", path.display()),
                            partial_exists: partial.exists(),
                        };
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return FinalizedLaneOutcome::PublishFailed {
                            path: path.to_path_buf(),
                            error: format!("cannot inspect destination {}: {error}", path.display()),
                            partial_exists: partial.exists(),
                        };
                    }
                }
            }
            if let Err(error) = take.verify_path(&partial) {
                return FinalizedLaneOutcome::PublishFailed {
                    path: path.to_path_buf(),
                    error: format!("verify the finalized take {}: {error}", partial.display()),
                    partial_exists: partial.exists(),
                };
            }
            if let Err(error) = finalize_take(&partial, path) {
                return FinalizedLaneOutcome::PublishFailed {
                    path: path.to_path_buf(),
                    error,
                    partial_exists: partial.exists(),
                };
            }
            let asset = match loader.load_recording(path, sample_rate, take) {
                Ok(asset) => asset,
                Err(error) => {
                    return FinalizedLaneOutcome::PrepareFailed {
                        path: path.to_path_buf(),
                        error: format!("{}: {error}", path.display()),
                    };
                }
            };
            let prepared = PreparedAudio::from_asset(asset);
            if prepared.frames() != frames {
                return FinalizedLaneOutcome::PrepareFailed {
                    path: path.to_path_buf(),
                    error: format!(
                        "finalized take has {} frames, expected {frames}: {}",
                        prepared.frames(),
                        path.display()
                    ),
                };
            }
            FinalizedLaneOutcome::Ready {
                path: path.to_path_buf(),
                frames,
                prepared,
            }
        }
    }
}

impl FinalizerWork {
    /// Begin nonblocking stream shutdown when finalizer thread creation fails.
    /// Do NOT stop the writers yet: the callback owner may have committed a
    /// frame that it has not finished delivering to every lane. Writers are
    /// stopped only after the stream callback has retired.
    fn begin_recovery_shutdown(&mut self) {
        self.clock.request_stop();
        self.clock.begin_teardown();
        if let Some(stream) = self.stream.as_mut() {
            stream.begin_shutdown_nonblocking();
        }
    }

    fn workers_finished(&self) -> bool {
        self.primary
            .as_ref()
            .is_none_or(std::thread::JoinHandle::is_finished)
            && self
                .secondary
                .iter()
                .all(|worker| worker.as_ref().is_none_or(std::thread::JoinHandle::is_finished))
    }

    fn start_stream_teardown(&mut self) {
        if self.stream_teardown.is_some() {
            return;
        }
        #[cfg(test)]
        if TEST_FAIL_TEARDOWN_SPAWNS.with(|remaining| {
            let count = remaining.get();
            if count > 0 {
                remaining.set(count - 1);
                true
            } else {
                false
            }
        }) {
            return;
        }
        let Some(stream) = self.stream.take() else {
            return;
        };
        let slot = Arc::new(Mutex::new(Some(stream)));
        let worker_slot = Arc::clone(&slot);
        let (sender, receiver) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("rustie-capture-teardown".into())
            .spawn(move || {
                // Backend Stream::drop may join a callback thread (ALSA/JACK)
                // or wait for Pulse callback completion. Keep that blocking
                // teardown off the UI thread.
                let stream = worker_slot
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take();
                drop(stream);
                let _ = sender.send(());
            });
        if spawned.is_ok() {
            self.stream_teardown = Some(receiver);
        } else {
            self.stream = slot
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take();
        }
    }

    /// Advance persistent-failure recovery without blocking the UI. Returns
    /// true once producers are quiesced, writers are stopped and have all
    /// retired, and the stream teardown owner has finished.
    fn advance_recovery_shutdown(&mut self) -> bool {
        if self.stream.is_some() {
            self.start_stream_teardown();
        }
        // Without a completion receiver the live stream is still owned here:
        // never signal writers or latch the endpoint until teardown completes.
        if self.stream.is_some() {
            return false;
        }
        if let Some(receiver) = &self.stream_teardown {
            match receiver.try_recv() {
                Ok(()) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.stream_teardown = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            }
        }
        // Producer quiescence is established: closing the stream has
        // completed. Only then signal the writers so every committed frame
        // drains to every lane.
        self.clock.begin_teardown();
        self.clock.latch_end_after_stream_closed();
        self.stop.store(true, Ordering::Release);
        self.workers_finished()
    }

    fn abort_after_spawn_failure(mut self) -> String {
        debug_assert!(
            self.stream.is_none() && self.stream_teardown.is_none(),
            "abort_after_spawn_failure requires completed stream teardown"
        );
        self.clock.request_stop();
        self.clock.begin_teardown();
        // Callers only invoke this after callback retirement; Drop is
        // nonblocking once the callback owner has signalled done.
        drop(self.stream.take());
        self.clock.latch_end_after_stream_closed();
        self.stop.store(true, Ordering::Release);
        let primary = join_take_worker(self.primary.take());
        let secondary = self
            .secondary
            .drain(..)
            .map(join_take_worker)
            .collect::<Vec<_>>();
        let mut errors = Vec::new();
        if let Err(error) = primary {
            errors.push(format!("primary writer: {error}"));
        }
        for (index, result) in secondary.into_iter().enumerate() {
            if let Err(error) = result {
                errors.push(format!("secondary writer {}: {error}", index + 1));
            }
        }
        let partials = self
            .preparation
            .take()
            .map(|preparation| {
                std::iter::once(preparation.primary_path)
                    .chain(preparation.secondary_paths)
                    .map(|path| partial_path(&path).display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let writer_detail = if errors.is_empty() {
            String::new()
        } else {
            format!(" ({})", errors.join("; "))
        };
        format!(
            "finalizer thread could not start; writers stopped and retired{writer_detail}. recovery partials may remain at {partials}"
        )
    }

    fn run(mut self) -> FinalizedGroup {
        // Close the capture stream before signalling stop so no producer can
        // write after the writers drain the queued frames. Mark teardown
        // first so backend errors caused by closing the stream are not
        // mistaken for a capture failure.
        self.clock.begin_teardown();
        if let Some(receiver) = self.stream_teardown.take() {
            // A recovery teardown thread already owns the stream; wait for
            // its callback retirement off the UI thread before stopping writers.
            let _ = receiver.recv();
        } else {
            drop(self.stream.take());
        }
        self.clock.latch_end_after_stream_closed();
        self.stop.store(true, Ordering::Release);
        let primary = join_take_worker(self.primary.take());
        let secondary = self
            .secondary
            .drain(..)
            .map(join_take_worker)
            .collect::<Vec<_>>();
        let preparation = self
            .preparation
            .take()
            .expect("preparation is consumed once by the finalizer");
        let group_mode = !preparation.secondary_paths.is_empty();
        let mut loader = preparation.loader;
        let primary = prepare_finalized_lane(
            &mut loader,
            preparation.sample_rate,
            &preparation.primary_path,
            primary,
            group_mode,
        );
        let secondary = preparation
            .secondary_paths
            .into_iter()
            .zip(secondary)
            .map(|(path, result)| {
                prepare_finalized_lane(&mut loader, preparation.sample_rate, &path, result, group_mode)
            })
            .collect();
        FinalizedGroup {
            generation: self.generation,
            loader,
            primary,
            secondary,
            recovery_failure: self.recovery_failure,
        }
    }
}

impl Drop for FinalizerWork {
    fn drop(&mut self) {
        // Last-resort synchronous drain (drop/exit path): close the stream
        // before signalling writers so committed frames reach every lane.
        if self.stream.is_some()
            || self.stream_teardown.is_some()
            || self.primary.is_some()
            || !self.secondary.is_empty()
        {
            self.clock.request_stop();
            self.clock.begin_teardown();
            if let Some(receiver) = self.stream_teardown.take() {
                let _ = receiver.recv();
            } else {
                drop(self.stream.take());
            }
            self.clock.latch_end_after_stream_closed();
            self.stop.store(true, Ordering::Release);
            let _ = join_take_worker(self.primary.take());
            for worker in self.secondary.drain(..) {
                let _ = join_take_worker(worker);
            }
        }
    }
}

fn join_take_worker(
    worker: Option<std::thread::JoinHandle<Result<FinalizedRecording, String>>>,
) -> Result<FinalizedRecording, String> {
    worker
        .and_then(|worker| worker.join().ok())
        .unwrap_or_else(|| Err("recording writer thread crashed".into()))
}

fn try_spawn_finalizer_worker(
    slot: Arc<Mutex<Option<FinalizerWork>>>,
    sender: std::sync::mpsc::Sender<Result<FinalizedGroup, String>>,
) -> Option<std::thread::JoinHandle<()>> {
    #[cfg(test)]
    if TEST_FAIL_FINALIZER_SPAWN.with(|failed| failed.get()) {
        return None;
    }
    std::thread::Builder::new()
        .name("rustie-take-finalizer".into())
        .spawn(move || {
            let Some(work) = slot
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take()
            else {
                return;
            };
            let group = work.run();
            let _ = sender.send(Ok(group));
        })
        .ok()
}

#[allow(clippy::too_many_arguments)]
fn spawn_group_finalizer(
    generation: u64,
    clock: Arc<CaptureClock>,
    stream: Option<PinnedCaptureStream>,
    stop: Arc<AtomicBool>,
    primary: Option<std::thread::JoinHandle<Result<FinalizedRecording, String>>>,
    secondary: Vec<Option<std::thread::JoinHandle<Result<FinalizedRecording, String>>>>,
    preparation: FinalizerPreparation,
) -> FinalizerSpawn {
    let (sender, receiver) = std::sync::mpsc::channel();
    let work = FinalizerWork {
        generation,
        clock,
        stream,
        stream_teardown: None,
        stop,
        primary,
        secondary,
        preparation: Some(preparation),
        recovery_failure: false,
    };
    let slot = Arc::new(Mutex::new(Some(work)));
    let handle = try_spawn_finalizer_worker(Arc::clone(&slot), sender.clone());
    let recovery = if handle.is_none() {
        if let Some(work) = slot
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_mut()
        {
            work.recovery_failure = true;
            work.begin_recovery_shutdown();
        }
        Some(FinalizerRecovery { slot, sender })
    } else {
        None
    };
    (receiver, handle, recovery)
}

struct FinishedLane {
    track_id: u64,
    path: PathBuf,
    calibration: Option<CalibratedTake>,
    output_delay_frames: u64,
    arm_frame: u64,
    dropped: u64,
    result: Result<FinalizedRecording, String>,
}

struct GroupCandidate {
    label: String,
    track_id: u64,
    path: PathBuf,
    partial: PathBuf,
    take: FinalizedRecording,
    frames: u64,
    start_frame: u64,
    source_trim: u64,
    dropped: u64,
}

struct PreparedGroupCommit {
    label: String,
    track_id: u64,
    path: PathBuf,
    frames: u64,
    start_frame: u64,
    source_trim: u64,
    dropped: u64,
}

struct PublicationLane {
    label: String,
    track_id: u64,
    path: PathBuf,
    frames: u64,
    start_frame: u64,
    source_trim: u64,
    dropped: u64,
    prepared: Option<PreparedAudio>,
}

struct AddedTrackRollback {
    next_id: u64,
    selected_track: Option<u64>,
    selected_clip: Option<u64>,
    dirty: bool,
    status: String,
    track_count: usize,
}

impl Studio {
    fn rollback_added_audio_track(
        &mut self,
        snapshot: &AddedTrackRollback,
        track_id: u64,
    ) {
        if self.project.tracks.len() > snapshot.track_count {
            self.project.tracks.retain(|track| track.id != track_id);
            self.track_monitors.remove(&track_id);
        }
        self.next_id = snapshot.next_id;
        self.selected_track = snapshot.selected_track;
        self.selected_clip = snapshot.selected_clip;
        self.dirty = snapshot.dirty;
        self.status = snapshot.status.clone();
    }
}

#[derive(Clone)]
struct ResolvedInputRoute {
    track_id: u64,
    input: Option<String>,
    input_id: Option<String>,
    channels: Option<RecordInputChannels>,
}

#[derive(Default)]
struct CaptureControl {
    secondary: Vec<SecondaryTake>,
    finalization: Option<FinalizationChannel>,
    queued: Option<QueuedRecordIntent>,
    lane_peaks: Vec<(u64, Arc<AtomicU32>)>,
    routes: Vec<ResolvedInputRoute>,
}

struct CapturePreview {
    bins: Mutex<PreviewBins>,
    control: Mutex<CaptureControl>,
}

struct PreviewBins {
    peaks: [f32; PREVIEW_BINS],
    len: usize,
    frames_per_bin: u64,
}

impl CapturePreview {
    fn new() -> Self {
        Self {
            bins: Mutex::new(PreviewBins {
                peaks: [0.0; PREVIEW_BINS],
                len: 0,
                frames_per_bin: 256,
            }),
            control: Mutex::new(CaptureControl::default()),
        }
    }

    fn snapshot(&self) -> (u64, Vec<f32>) {
        let bins = self.bins.lock().unwrap();
        (bins.frames_per_bin, bins.peaks[..bins.len].to_vec())
    }

    fn set_secondary(&self, lanes: Vec<SecondaryTake>) {
        self.control.lock().unwrap().secondary = lanes;
    }

    fn has_secondary(&self) -> bool {
        !self.control.lock().unwrap().secondary.is_empty()
    }

    fn any_secondary_finished(&self) -> bool {
        self.control
            .lock()
            .unwrap()
            .secondary
            .iter()
            .any(|lane| {
                lane.worker
                    .as_ref()
                    .is_some_and(std::thread::JoinHandle::is_finished)
            })
    }

    fn set_lane_peaks(&self, lanes: Vec<(u64, Arc<AtomicU32>)>) {
        self.control.lock().unwrap().lane_peaks = lanes;
    }

    fn lane_peak(&self, track_id: u64) -> Option<f32> {
        self.control
            .lock()
            .unwrap()
            .lane_peaks
            .iter()
            .find_map(|(id, peak)| {
                (*id == track_id).then(|| f32::from_bits(peak.load(Ordering::Relaxed)))
            })
    }

    fn lane_peak_track_ids(&self) -> Vec<u64> {
        self.control
            .lock()
            .unwrap()
            .lane_peaks
            .iter()
            .map(|(id, _)| *id)
            .collect()
    }

    fn secondary_track_ids(&self) -> Vec<u64> {
        self.control
            .lock()
            .unwrap()
            .secondary
            .iter()
            .map(|lane| lane.track_id)
            .collect()
    }

    fn take_secondary(&self) -> Vec<SecondaryTake> {
        std::mem::take(&mut self.control.lock().unwrap().secondary)
    }

    fn take_secondary_workers(
        &self,
    ) -> Vec<Option<std::thread::JoinHandle<Result<FinalizedRecording, String>>>> {
        self.control
            .lock()
            .unwrap()
            .secondary
            .iter_mut()
            .map(|lane| lane.worker.take())
            .collect()
    }

    fn secondary_paths(&self) -> Vec<PathBuf> {
        self.control
            .lock()
            .unwrap()
            .secondary
            .iter()
            .map(|lane| lane.path.clone())
            .collect()
    }

    fn begin_finalization(
        &self,
        generation: u64,
        receiver: std::sync::mpsc::Receiver<Result<FinalizedGroup, String>>,
        handle: Option<std::thread::JoinHandle<()>>,
        recovery: Option<FinalizerRecovery>,
    ) -> Result<(), String> {
        let mut control = self.control.lock().unwrap();
        if control.finalization.is_some() {
            return Err("the take is already finalizing".into());
        }
        control.finalization = Some(FinalizationChannel {
            generation,
            receiver,
            handle,
            recovery,
        });
        Ok(())
    }

    fn is_finalizing(&self) -> bool {
        self.control.lock().unwrap().finalization.is_some()
    }

    fn poll_finalization(&self) -> Option<Result<FinalizedGroup, String>> {
        let mut control = self.control.lock().unwrap();
        let expected = control.finalization.as_ref()?.generation;
        let abandoned = {
            let channel = control.finalization.as_mut()?;
            if let Some(recovery) = channel.recovery.as_ref() {
                if let Some(handle) = try_spawn_finalizer_worker(
                    Arc::clone(&recovery.slot),
                    recovery.sender.clone(),
                ) {
                    channel.handle = Some(handle);
                    channel.recovery = None;
                    None
                } else {
                    let ready = recovery
                        .slot
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .as_mut()
                        .is_some_and(FinalizerWork::advance_recovery_shutdown);
                    if ready {
                        let recovery = channel.recovery.take().expect("recovery exists");
                        Some(
                            recovery
                                .slot
                                .lock()
                                .unwrap_or_else(|error| error.into_inner())
                                .take()
                                .expect("pending finalizer work"),
                        )
                    } else {
                        None
                    }
                }
            } else {
                None
            }
        };
        if let Some(work) = abandoned {
            let channel = control.finalization.take().expect("finalization channel");
            drop(control);
            let error = work.abort_after_spawn_failure();
            if let Some(handle) = channel.handle {
                let _ = handle.join();
            }
            return Some(Err(error));
        }
        let ready: Result<FinalizedGroup, String> = match control
            .finalization
            .as_ref()?
            .receiver
            .try_recv()
        {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("recording finalizer stopped unexpectedly".into())
            }
        };
        let channel = control.finalization.take().expect("finalization channel");
        drop(control);
        if let Some(handle) = channel.handle {
            let _ = handle.join();
        }
        Some(match ready {
            Ok(group) if group.generation != expected => Err(
                "recording finalization result did not match the capture generation".into(),
            ),
            other => other,
        })
    }

    fn wait_finalization(&self) -> Result<FinalizedGroup, String> {
        loop {
            let mut control = self.control.lock().unwrap();
            let Some(channel) = control.finalization.as_mut() else {
                return Err("the take is not finalizing".to_string());
            };
            if let Some(recovery) = channel.recovery.as_ref() {
                if let Some(handle) = try_spawn_finalizer_worker(
                    Arc::clone(&recovery.slot),
                    recovery.sender.clone(),
                ) {
                    channel.handle = Some(handle);
                    channel.recovery = None;
                } else {
                    let ready = recovery
                        .slot
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .as_mut()
                        .is_some_and(FinalizerWork::advance_recovery_shutdown);
                    if ready {
                        let channel = control.finalization.take().expect("finalization channel");
                        drop(control);
                        let recovery = channel.recovery.expect("recovery exists");
                        let work = recovery
                            .slot
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .take()
                            .expect("pending finalizer work");
                        return Err(work.abort_after_spawn_failure());
                    }
                    drop(control);
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
            }
            let channel = control.finalization.take().expect("finalization channel");
            drop(control);
            let result = channel
                .receiver
                .recv()
                .map_err(|_| "recording finalizer stopped unexpectedly".to_string())?;
            if let Some(handle) = channel.handle {
                let _ = handle.join();
            }
            let group = result?;
            if group.generation != channel.generation {
                return Err(
                    "recording finalization result did not match the capture generation".into(),
                );
            }
            return Ok(group);
        }
    }

    /// Join a transferred finalizer when the recorder is dropped before poll.
    fn shutdown_finalization(&self) {
        let channel = self.control.lock().unwrap().finalization.take();
        let Some(channel) = channel else {
            return;
        };
        if let Some(handle) = channel.handle {
            let _ = handle.join();
        } else if let Some(recovery) = channel.recovery {
            let work = recovery
                .slot
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take();
            if let Some(work) = work {
                let spawned = std::thread::Builder::new()
                    .name("rustie-take-recovery-drop".into())
                    .spawn(move || drop(work));
                if let Err(error) = spawned {
                    eprintln!("Rusty recovery teardown thread could not start: {error}");
                }
            }
        }
    }

    fn set_queued(&self, intent: Option<QueuedRecordIntent>) {
        self.control.lock().unwrap().queued = intent;
    }

    fn has_queued(&self) -> bool {
        self.control.lock().unwrap().queued.is_some()
    }

    fn take_queued(&self) -> Option<QueuedRecordIntent> {
        self.control.lock().unwrap().queued.take()
    }

    fn set_routes(&self, routes: Vec<ResolvedInputRoute>) {
        self.control.lock().unwrap().routes = routes;
    }

    fn routes(&self) -> Vec<ResolvedInputRoute> {
        self.control.lock().unwrap().routes.clone()
    }
}

impl PreviewBins {
    fn push(&mut self, peak: f32) -> u64 {
        self.peaks[self.len] = peak;
        self.len += 1;
        if self.len == self.peaks.len() {
            for index in 0..self.len / 2 {
                self.peaks[index] = self.peaks[index * 2].max(self.peaks[index * 2 + 1]);
            }
            self.len /= 2;
            self.frames_per_bin *= 2;
        }
        self.frames_per_bin
    }
}

fn audio_placement_offset_frames(audio: &AudioClip, rate: u32) -> i64 {
    let numerator = i128::from(audio.placement_offset_ns) * i128::from(rate);
    ((numerator + numerator.signum() * 500_000_000) / 1_000_000_000) as i64
}

#[cfg(test)]
thread_local! {
    static TEST_TAKE_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    static TEST_FAIL_FINALIZER_SPAWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_FAIL_TEARDOWN_SPAWNS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn take_directory() -> PathBuf {
    #[cfg(test)]
    if let Some(directory) = TEST_TAKE_DIR.with(|directory| directory.borrow().clone()) {
        return directory;
    }
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
        .join("Music/Rusty Recordings")
}

fn next_take_path(track_id: u64) -> Result<PathBuf, String> {
    let directory = take_directory();
    fs::create_dir_all(&directory).map_err(|error| format!("recording directory: {error}"))?;
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).map_or(0, |time| time.as_millis());
    let mut path = directory.join(format!("Take-{timestamp}-{track_id}.wav"));
    let mut suffix = 1;
    while path.exists() || partial_path(&path).exists() {
        path = directory.join(format!("Take-{timestamp}-{track_id}-{suffix}.wav"));
        suffix += 1;
    }
    Ok(path)
}

fn spawn_wav_writer(
    path: PathBuf,
    consumer: rtrb::Consumer<StereoFrame>,
    stopped: Arc<AtomicBool>,
    rate: u32,
    channels: u16,
    preview: Arc<CapturePreview>,
) -> Result<std::thread::JoinHandle<Result<FinalizedRecording, String>>, String> {
    spawn_wav_writer_until(path, consumer, move || stopped.load(Ordering::Acquire), rate, channels, preview, None, None)
}

/// Loop recording (brief 210). The writer closes the current pass after
/// `length` frames of the monotonic capture stream and continues in a new
/// file it claims itself, so a pass is never overwritten or reused. Closed
/// passes wait here, with the path they are published under, for the UI.
struct LoopPasses {
    length: u64,
    base: PathBuf,
    /// Maximum passes this recording may produce (remaining track lane
    /// capacity when the take started). The writer stops at the first loop
    /// boundary that would exceed it, so completed handles stay bounded.
    max_passes: usize,
    limit_reached: AtomicBool,
    completed: Mutex<Vec<(PathBuf, FinalizedRecording)>>,
    /// Final path of the pass being written (its `.partial` is on disk).
    current: Mutex<PathBuf>,
}

impl LoopPasses {
    #[cfg(test)]
    fn new(length: u64, base: PathBuf) -> Arc<Self> {
        Self::with_limit(length, base, usize::MAX)
    }

    fn with_limit(length: u64, base: PathBuf, max_passes: usize) -> Arc<Self> {
        Arc::new(Self {
            length: length.max(1),
            max_passes,
            limit_reached: AtomicBool::new(false),
            current: Mutex::new(base.clone()),
            base,
            completed: Mutex::new(Vec::new()),
        })
    }

    /// Claim the `.partial` file of pass `number` (1-based) without replacing
    /// any file: an occupied name gets a numeric suffix.
    fn claim(&self, number: usize) -> Result<(PathBuf, fs::File), String> {
        let stem = self.base.file_stem().map_or_else(|| "take".into(), |stem| stem.to_string_lossy().into_owned());
        for suffix in 0..10_000 {
            let name = if suffix == 0 { format!("{stem}-pass{number}.wav") } else { format!("{stem}-pass{number}-{suffix}.wav") };
            let path = self.base.with_file_name(name);
            if path.exists() {
                continue;
            }
            match fs::OpenOptions::new().read(true).write(true).create_new(true).open(partial_path(&path)) {
                Ok(file) => return Ok((path, file)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(format!("create loop pass {}: {error}", path.display())),
            }
        }
        Err(format!("no free name for loop pass {number} beside {}", self.base.display()))
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_wav_writer_until(
    path: PathBuf,
    mut consumer: rtrb::Consumer<StereoFrame>,
    stopped: impl Fn() -> bool + Send + 'static,
    rate: u32,
    channels: u16,
    preview: Arc<CapturePreview>,
    capture_clock: Option<Arc<CaptureClock>>,
    passes: Option<Arc<LoopPasses>>,
) -> Result<std::thread::JoinHandle<Result<FinalizedRecording, String>>, String> {
    spawn_wav_writer_from(path, move |_| consumer.pop().ok(), stopped, rate, channels, preview, capture_clock, passes)
}

#[cfg(test)]
thread_local! {
    /// Per-lane writer outcomes consumed by `spawn_wav_writer_from` in test
    /// start paths. `Some(None)` lets a lane succeed; `Some(Some(error))`
    /// makes its writer thread fail; an empty queue is the normal path.
    static TEST_NEXT_WRITER_OUTCOMES: std::cell::RefCell<std::collections::VecDeque<Option<String>>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

#[allow(clippy::too_many_arguments)]
fn spawn_wav_writer_from(
    path: PathBuf,
    next_frame: impl FnMut(bool) -> Option<StereoFrame> + Send + 'static,
    stopped: impl Fn() -> bool + Send + 'static,
    rate: u32,
    channels: u16,
    preview: Arc<CapturePreview>,
    capture_clock: Option<Arc<CaptureClock>>,
    passes: Option<Arc<LoopPasses>>,
) -> Result<std::thread::JoinHandle<Result<FinalizedRecording, String>>, String> {
    // Claim the partial path before starting capture. An existing partial
    // can belong to another writer or a take the owner wants to recover.
    let file = fs::OpenOptions::new().read(true).write(true).create_new(true).open(&path)
        .map_err(|error| format!("create recording {}: {error}", path.display()))?;
    #[cfg(test)]
    if let Some(outcome) =
        TEST_NEXT_WRITER_OUTCOMES.with(|slot| slot.borrow_mut().pop_front())
        && let Some(error) = outcome
    {
        drop(file);
        return std::thread::Builder::new()
            .name("rustie-wav-recorder".into())
            .spawn(move || Err(error))
            .map_err(|e| format!("start wav writer: {e}"));
    }
    std::thread::Builder::new().name("rustie-wav-recorder".into())
        .spawn(move || -> Result<FinalizedRecording, String> {
            write_take_from(file, next_frame, stopped, rate, channels, preview, capture_clock, passes)
        }).map_err(|e| {
            let _ = fs::remove_file(path);
            format!("start wav writer: {e}")
        })
}

/// One finalized-on-close WAV and its streaming index.
struct PassFile {
    wav: hound::WavWriter<std::io::BufWriter<fs::File>>,
    index: RecordingIndex,
    index_file: fs::File,
    channels: u16,
    frames: u64,
}

impl PassFile {
    fn open(file: fs::File, rate: u32, channels: u16) -> Result<Self, String> {
        let index_file = file.try_clone().map_err(|error| error.to_string())?;
        let index = RecordingIndex::new(rate, channels).map_err(|error| error.to_string())?;
        let spec = hound::WavSpec { channels, sample_rate: rate,
            bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
        let wav = hound::WavWriter::new(std::io::BufWriter::new(file), spec)
            .map_err(|e| format!("create recording: {e}"))?;
        Ok(Self { wav, index, index_file, channels, frames: 0 })
    }

    fn push(&mut self, frame: StereoFrame) -> Result<(), String> {
        self.wav.write_sample(frame.left).map_err(|e| e.to_string())?;
        if self.channels == 2 {
            self.wav.write_sample(frame.right).map_err(|e| e.to_string())?;
        }
        self.index.push(frame);
        self.frames += 1;
        Ok(())
    }

    fn finish(self) -> Result<FinalizedRecording, String> {
        self.wav.finalize().map_err(|e| e.to_string())?;
        self.index.finish(self.index_file).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn write_take(
    file: fs::File,
    consumer: rtrb::Consumer<StereoFrame>,
    stopped: impl Fn() -> bool,
    rate: u32,
    channels: u16,
    preview: Arc<CapturePreview>,
    capture_clock: Option<Arc<CaptureClock>>,
    passes: Option<Arc<LoopPasses>>,
) -> Result<FinalizedRecording, String> {
    let mut consumer = consumer;
    write_take_from(file, move |_| consumer.pop().ok(), stopped, rate, channels, preview, capture_clock, passes)
}

#[allow(clippy::too_many_arguments)]
fn write_take_from(
    file: fs::File,
    mut next_frame: impl FnMut(bool) -> Option<StereoFrame>,
    stopped: impl Fn() -> bool,
    rate: u32,
    channels: u16,
    preview: Arc<CapturePreview>,
    capture_clock: Option<Arc<CaptureClock>>,
    passes: Option<Arc<LoopPasses>>,
) -> Result<FinalizedRecording, String> {
    let mut pass = PassFile::open(file, rate, channels)?;
    let mut number = 1;
    let mut frames = 0_u64;
    let mut frames_per_bin = preview.bins.lock().unwrap().frames_per_bin;
    let mut peak = 0.0_f32;
    let write = |pass: &mut PassFile, number: &mut usize, frame: StereoFrame| -> Result<bool, String> {
        if let Some(passes) = &passes && pass.frames == passes.length {
            if *number >= passes.max_passes {
                passes.limit_reached.store(true, Ordering::Release);
                return Ok(false);
            }
            // Close this pass at the loop wrap, then continue in a new file.
            *number += 1;
            let (path, file) = passes.claim(*number)?;
            let next = PassFile::open(file, rate, channels)?;
            let closed = std::mem::replace(pass, next).finish()?;
            let previous = std::mem::replace(&mut *passes.current.lock().unwrap(), path);
            passes.completed.lock().unwrap().push((previous, closed));
        }
        pass.push(frame)?;
        Ok(true)
    };
    'recording: loop {
        // Read the stop flag before checking the ring. Once stop is
        // visible, all frames published by the retired input stream
        // must be visible to this pop too.
        let stopping = stopped();
        match next_frame(stopping) {
            Some(frame) => {
                if frames == 0 && let Some(clock) = &capture_clock {
                    let padding = clock.timed_first_offset.load(Ordering::Acquire);
                    for _ in 0..padding {
                        if !write(&mut pass, &mut number, StereoFrame::ZERO)? {
                            break 'recording;
                        }
                    }
                    frames = padding;
                    for _ in 0..padding / frames_per_bin {
                        frames_per_bin = preview.bins.lock().unwrap().push(0.0);
                    }
                }
                if !write(&mut pass, &mut number, frame)? {
                    break 'recording;
                }
                frames += 1;
                peak = peak.max(frame.left.abs()).max(frame.right.abs());
                if frames.is_multiple_of(frames_per_bin) {
                    frames_per_bin = preview.bins.lock().unwrap().push(peak);
                    peak = 0.0;
                }
            }
            None if stopping => break,
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    pass.finish()
}

#[cfg(feature = "native-pipewire")]
fn pipewire_track_channels(
    config: &daw_engine::driver_pipewire::PipeWireConfig,
    track: &Track,
) -> Option<RecordInputChannels> {
    match track.record_input_id.as_deref().or(track.record_input.as_deref()) {
        Some(selected) if config.input.as_deref() != Some(selected) => None,
        _ => Some(track.record_input_channels),
    }
}

const CAPTURE_FRAGMENT_FRAMES: u32 = 512;
const CAPTURE_OPEN_TIMEOUT: Duration = Duration::from_secs(2);
const CAPTURE_STALL_TIMEOUT: Duration = Duration::from_millis(1500);
const INPUT_DISCOVERY_INTERVAL: Duration = Duration::from_secs(2);

// A take owns its input until the last callback has finished.
enum PinnedCaptureStream {
    Pulse { _stream: PulseCaptureStream },
    Alsa {
        _stream: cpal::Stream,
        // Declared after the stream so the PCM closes before the card goes back.
        _card: Option<Arc<daw_engine::alsa_reserve::CardReservation>>,
    },
    Jack { _stream: cpal::Stream, route: Option<daw_engine::driver::JackRoute> },
    #[cfg(test)]
    Test,
    #[cfg(test)]
    TestJack { route: Mutex<Option<daw_engine::driver::JackRoute>> },
    #[cfg(test)]
    #[allow(dead_code)]
    TestBackendCallback(DelayedBackendStream),
}

#[cfg(test)]
struct DelayedBackendStream {
    entered: Arc<AtomicBool>,
    dropped: Arc<AtomicBool>,
    release: Arc<(Mutex<bool>, std::sync::Condvar)>,
}

#[cfg(test)]
impl Drop for DelayedBackendStream {
    fn drop(&mut self) {
        self.entered.store(true, Ordering::Release);
        let (lock, cvar) = &*self.release;
        let mut released = lock.lock().unwrap_or_else(|error| error.into_inner());
        while !*released {
            released = cvar.wait(released).unwrap_or_else(|error| error.into_inner());
        }
        self.dropped.store(true, Ordering::Release);
    }
}

impl PinnedCaptureStream {
    /// Begin nonblocking stream teardown for a recovery owner. The callback
    /// owner may still be delivering a committed frame; writers must not be
    /// stopped until the teardown owner completes the stream drop.
    fn begin_shutdown_nonblocking(&mut self) {
        if let Self::Pulse { _stream } = self {
            _stream.begin_shutdown();
        }
    }

    fn jack_route(&self) -> Option<daw_engine::driver::JackRoute> {
        match self {
            Self::Jack { route, .. } => route.clone(),
            #[cfg(test)]
            Self::TestJack { route } => route
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone(),
            _ => None,
        }
    }

    fn restore_jack_route(&self, previous: Option<&daw_engine::driver::JackRoute>) -> Result<(), String> {
        if let Some(previous) = previous {
            #[cfg(test)]
            match self {
                Self::Test | Self::TestBackendCallback(_) => {
                    let _ = previous;
                    return Ok(());
                }
                Self::TestJack { route } => {
                    TEST_JACK_RESTORE_EVENTS.with(|events| {
                        events.borrow_mut().push(previous.peer_channels())
                    });
                    if let Some(error) =
                        TEST_JACK_RESTORE_ERROR.with(|slot| slot.borrow_mut().take())
                    {
                        return Err(error);
                    }
                    *route.lock().unwrap_or_else(|error| error.into_inner()) = Some(
                        daw_engine::driver::JackRoute::from_channel_peers(
                            &previous.peer_channels(),
                        ),
                    );
                    return Ok(());
                }
                _ => {}
            }
            let current = self.jack_route().ok_or("cannot reopen the previous jack capture route")?;
            current.restore(previous, true)?;
        }
        Ok(())
    }
}

fn validate_shared_jack_routes(routes: &[(u64, Vec<Vec<String>>)]) -> Result<(), String> {
    let mut first: Option<(u64, &Vec<Vec<String>>)> = None;
    for (track_id, peers) in routes {
        if let Some((first_track, first_peers)) = first {
            if *peers != *first_peers {
                return Err(format!(
                    "armed tracks {first_track} and {track_id} have different saved JACK capture patch mappings. reconnect them to one patched source set, or use matching mappings."
                ));
            }
        } else {
            first = Some((*track_id, peers));
        }
    }
    Ok(())
}

struct PulseCaptureStream {
    socket: UnixStream,
    callback_done: std::sync::mpsc::Receiver<()>,
    shutdown_started: bool,
    callback_retired: bool,
}

impl PulseCaptureStream {
    fn begin_shutdown(&mut self) {
        if !self.shutdown_started {
            self.shutdown_started = true;
            // A dedicated connection lets teardown immediately cancel
            // outstanding protocol operations without waiting for the
            // callback thread to finish.
            let _ = self.socket.shutdown(std::net::Shutdown::Both);
        }
    }

}

impl Drop for PulseCaptureStream {
    fn drop(&mut self) {
        self.begin_shutdown();
        if !self.callback_retired {
            let _ = self.callback_done.recv();
            self.callback_retired = true;
        }
    }
}

struct TimedInputGate {
    telemetry: Arc<EngineTelemetry>,
    rate: u32,
    limit: u64,
    offset: Option<i64>,
}

struct TimedHardwareInput<'a> {
    clock: &'a CaptureClock,
    source: &'a CaptureSource,
    channels: InputChannelMap,
    channel_maps: Vec<InputChannelMap>,
    gate_offset: std::sync::OnceLock<Option<i64>>,
}

/// Validate every armed channel map against the actual acquired output once
/// the real driver (device, rate, buffer, route qualifier and JACK period)
/// exists. The shared timing gate has one offset, so differing applicable
/// corrections must be refused before the transport is released.
#[allow(clippy::too_many_arguments)]
fn shared_input_calibration_offset(
    settings: &AppSettings,
    source: &CaptureSource,
    channels: InputChannelMap,
    channel_maps: &[InputChannelMap],
    info: &daw_engine::DriverInfo,
    observed_buffer: u32,
    buffer_frames: u32,
    hardware_output: bool,
) -> Result<Option<i64>, String> {
    if hardware_output {
        return Ok(None);
    }
    let primary = input_offset_for_output(
        settings,
        source,
        channels,
        info,
        observed_buffer,
        buffer_frames,
    );
    let conflict = channel_maps.iter().any(|&map| {
        input_offset_for_output(settings, source, map, info, observed_buffer, buffer_frames)
            != primary
    });
    if conflict {
        Err("armed tracks have different applicable input calibration offsets for this output route. disarm all but one track, use matching channel maps, or clear that route calibration.".into())
    } else {
        Ok(primary)
    }
}

impl TimedHardwareInput<'_> {
    fn validate_calibration(&self, studio: &Studio, driver: &AudioDriver) -> Result<(), String> {
        let observed = driver
            .telemetry()
            .health
            .last_buffer_frames
            .load(Ordering::Relaxed);
        let offset = shared_input_calibration_offset(
            &studio.settings,
            self.source,
            self.channels,
            &self.channel_maps,
            driver.info(),
            observed,
            studio.buffer_frames,
            studio.hardware_outputs.master.is_some(),
        )?;
        let _ = self.gate_offset.set(offset);
        Ok(())
    }

    fn gate_offset(&self) -> Option<i64> {
        self.gate_offset.get().copied().flatten()
    }
}

const CAPTURE_STOPPED_BIT: u64 = 1 << 63;
const CAPTURE_FRAME_MASK: u64 = !CAPTURE_STOPPED_BIT;
const CAPTURE_FAULT_NONE: u32 = 0;
const CAPTURE_FAULT_OVERFLOW: u32 = 1;
const CAPTURE_FAULT_DISCONTINUITY: u32 = 2;
const CAPTURE_FAULT_DEVICE_FAILURE: u32 = 3;
const CAPTURE_FAULT_STALLED: u32 = 4;

struct CaptureClock {
    live_origin_ns: u64,
    timed_gate: std::sync::OnceLock<TimedInputGate>,
    timed_first_offset: AtomicU64,
    timed_finished: AtomicBool,
    origin: std::time::Instant,
    /// Intentional stream teardown suppresses error callbacks caused by
    /// closing the backend stream after the take endpoint is latched.
    teardown: AtomicBool,
    armed_ns: AtomicU64,
    first_capture: AtomicU64,
    first_callback: AtomicU64,
    input_age_ns: AtomicU64,
    xruns: AtomicU64,
    failed: AtomicBool,
    last_buffer_ns: AtomicU64,
    meter_peak: AtomicU32,
    /// Single atomic linearization word: low 63 bits are frames committed to
    /// every lane, high bit freezes the take at Stop or a capture fault.
    accepted_frames: AtomicU64,
    /// Capture sample rate used for sample-accurate boundary slicing.
    sample_rate: u32,
    /// Unique capture generation; late finalization or arm messages must
    /// match the take that owns this shared clock.
    generation: u64,
    /// Shared end frame for every lane, fixed once `accepted_frames` stops.
    end_frame: AtomicU64,
    /// First shared-delivery failure (ring overflow or backend input
    /// discontinuity). Once set, every lane stops at the same prefix.
    group_fault: AtomicBool,
    fault_cause: AtomicU32,
    fault_frame: AtomicU64,
    fault_track: AtomicU64,
}

impl Default for CaptureClock {
    fn default() -> Self {
        Self {
            live_origin_ns: live_clock_ns(),
            timed_gate: std::sync::OnceLock::new(),
            timed_first_offset: AtomicU64::new(0),
            timed_finished: AtomicBool::new(false),
            origin: Instant::now(),
            teardown: AtomicBool::new(false),
            armed_ns: AtomicU64::new(u64::MAX),
            first_capture: AtomicU64::new(u64::MAX),
            first_callback: AtomicU64::new(0),
            input_age_ns: AtomicU64::new(0),
            xruns: AtomicU64::new(0),
            failed: AtomicBool::new(false),
            last_buffer_ns: AtomicU64::new(u64::MAX),
            meter_peak: AtomicU32::new(0),
            accepted_frames: AtomicU64::new(0),
            sample_rate: 48_000,
            generation: 0,
            end_frame: AtomicU64::new(u64::MAX),
            group_fault: AtomicBool::new(false),
            fault_cause: AtomicU32::new(CAPTURE_FAULT_NONE),
            fault_frame: AtomicU64::new(u64::MAX),
            fault_track: AtomicU64::new(u64::MAX),
        }
    }
}

static CAPTURE_GENERATION: AtomicU64 = AtomicU64::new(1);

fn next_capture_generation() -> u64 {
    CAPTURE_GENERATION.fetch_add(1, Ordering::Relaxed)
}

impl CaptureClock {
    fn elapsed_ns(&self) -> u64 {
        self.origin.elapsed().as_nanos().min(u64::MAX as u128 - 1) as u64
    }

    fn committed_frames(&self) -> u64 {
        self.accepted_frames.load(Ordering::Acquire) & CAPTURE_FRAME_MASK
    }

    fn is_stopped(&self) -> bool {
        self.accepted_frames.load(Ordering::Acquire) & CAPTURE_STOPPED_BIT != 0
    }

    /// Commit one frame to every lane if Stop/fault has not won the
    /// linearization race. The count and stop bit share one CAS word, so a
    /// concurrent Stop sees exactly the committed prefix.
    fn commit_frame(&self) -> bool {
        let mut state = self.accepted_frames.load(Ordering::Acquire);
        loop {
            if state & CAPTURE_STOPPED_BIT != 0 {
                return false;
            }
            let next = state + 1;
            debug_assert_eq!(next & CAPTURE_STOPPED_BIT, 0, "capture frame count overflow");
            match self.accepted_frames.compare_exchange_weak(
                state,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(actual) => state = actual,
            }
        }
    }

    /// Freeze the take at one authoritative committed-frame count. Callbacks
    /// that lose this race to `commit_frame` cannot append after Stop, and
    /// frames already committed are preserved and counted in `end_frame`.
    fn request_stop(&self) {
        let mut state = self.accepted_frames.load(Ordering::Acquire);
        loop {
            if state & CAPTURE_STOPPED_BIT != 0 {
                return;
            }
            let next = state | CAPTURE_STOPPED_BIT;
            match self.accepted_frames.compare_exchange_weak(
                state,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    self.end_frame.store(state & CAPTURE_FRAME_MASK, Ordering::Release);
                    return;
                }
                Err(actual) => state = actual,
            }
        }
    }

    fn latch_end_after_stream_closed(&self) {
        if !self.is_stopped() {
            self.request_stop();
        }
    }

    /// Authoritative WAV extent expected from a writer for this capture:
    /// leading timed padding plus the frozen committed frame count.
    fn expected_wav_frames(&self) -> u64 {
        let committed = self.committed_frames();
        if committed == 0 {
            0
        } else {
            self.timed_first_offset
                .load(Ordering::Acquire)
                .saturating_add(committed)
        }
    }

    fn fault_kind(&self) -> Option<CaptureFaultKind> {
        if !self.group_fault.load(Ordering::Acquire) {
            return None;
        }
        match self.fault_cause.load(Ordering::Acquire) {
            CAPTURE_FAULT_OVERFLOW => Some(CaptureFaultKind::Overflow),
            CAPTURE_FAULT_DISCONTINUITY => Some(CaptureFaultKind::Discontinuity),
            CAPTURE_FAULT_DEVICE_FAILURE => Some(CaptureFaultKind::DeviceFailure),
            CAPTURE_FAULT_STALLED => Some(CaptureFaultKind::Stalled),
            _ => None,
        }
    }

    fn fault_metrics(&self) -> Option<CaptureFaultMetrics> {
        Some(CaptureFaultMetrics {
            kind: self.fault_kind()?,
            captured_frames: self.fault_frame.load(Ordering::Acquire),
        })
    }

    fn begin_teardown(&self) {
        self.teardown.store(true, Ordering::Release);
    }

    fn latch_fault(&self, track_id: u64, cause: u32) {
        let mut state = self.accepted_frames.load(Ordering::Acquire);
        loop {
            if state & CAPTURE_STOPPED_BIT != 0 {
                return;
            }
            let count = state & CAPTURE_FRAME_MASK;
            let next = state | CAPTURE_STOPPED_BIT;
            match self.accepted_frames.compare_exchange_weak(
                state,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    self.fault_cause.store(cause, Ordering::Release);
                    self.fault_frame.store(count, Ordering::Release);
                    self.fault_track.store(track_id, Ordering::Release);
                    self.end_frame.store(count, Ordering::Release);
                    self.group_fault.store(true, Ordering::Release);
                    return;
                }
                Err(actual) => state = actual,
            }
        }
    }

    fn latch_group_fault(&self, track_id: u64, _expected_frame: u64) {
        self.latch_fault(track_id, CAPTURE_FAULT_OVERFLOW);
    }

    /// Backend XRUN error callback. Pre-arm/startup XRUNs are counted only;
    /// once committed frames form a take prefix, the discontinuity freezes the
    /// common prefix so recovery callbacks never compress the missing interval.
    fn note_xrun(&self) {
        self.xruns.fetch_add(1, Ordering::Relaxed);
        if self.committed_frames() > 0 {
            self.latch_fault(0, CAPTURE_FAULT_DISCONTINUITY);
        }
    }

    /// Device-loss or backend failure callback. Errors after intentional
    /// stream teardown are ignored; a genuine pre-teardown failure latches
    /// the committed common prefix independently of UI polling order.
    fn note_device_failure(&self) {
        if self.teardown.load(Ordering::Acquire) {
            return;
        }
        // Latch the prefix first: any observer that sees `failed` (or the
        // device fault kind) must already see the authoritative fault state
        // even if Stop/finalization races this callback.
        self.latch_fault(0, CAPTURE_FAULT_DEVICE_FAILURE);
        self.failed.store(true, Ordering::Release);
    }

    /// The no-progress watchdog observed a silent stall. Latch the durable
    /// interruption before requesting teardown so publication cannot treat the
    /// prefix as clean or allow a queued restart after UI errors clear.
    fn note_capture_stall(&self) {
        if self.teardown.load(Ordering::Acquire) {
            return;
        }
        self.latch_fault(0, CAPTURE_FAULT_STALLED);
    }

    /// The native PipeWire writer owns the reader and drains its bounded
    /// `published_end` after Stop, so frames read during that drain still
    /// count toward the take even after the stop bit is latched.
    #[cfg(feature = "native-pipewire")]
    fn record_native_drained_frame(&self) {
        self.accepted_frames.fetch_add(1, Ordering::AcqRel);
    }

    #[cfg(feature = "native-pipewire")]
    fn finish_native_drain(&self) {
        self.end_frame
            .store(self.committed_frames(), Ordering::Release);
    }
}

/// Live capture mapping. Only the original three choices have a project
/// representation; additional physical routes remain session-only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputChannelMap {
    Mono(usize),
    Stereo(usize),
}

impl Default for InputChannelMap {
    fn default() -> Self { Self::Stereo(0) }
}

impl From<RecordInputChannels> for InputChannelMap {
    fn from(value: RecordInputChannels) -> Self {
        match value {
            RecordInputChannels::Mono1 => Self::Mono(0),
            RecordInputChannels::Mono2 => Self::Mono(1),
            RecordInputChannels::Stereo => Self::Stereo(0),
        }
    }
}

impl InputChannelMap {
    fn legacy(self) -> Option<RecordInputChannels> {
        match self {
            Self::Mono(0) => Some(RecordInputChannels::Mono1),
            Self::Mono(1) => Some(RecordInputChannels::Mono2),
            Self::Stereo(0) => Some(RecordInputChannels::Stereo),
            _ => None,
        }
    }

    fn options(channels: usize) -> impl Iterator<Item = Self> {
        (0..channels).map(Self::Mono).chain((0..channels / 2).map(|pair| Self::Stereo(pair * 2)))
    }

    fn for_source(self, channels: usize) -> Self {
        if self == Self::Stereo(0) && channels == 1 { Self::Mono(0) } else { self }
    }

    fn supported_by(self, channels: usize) -> bool {
        match self { Self::Mono(first) => first < channels, Self::Stereo(first) => first + 1 < channels }
    }

    fn wav_channels(self) -> u16 {
        match self { Self::Mono(_) => 1, Self::Stereo(_) => 2 }
    }

    fn label(self) -> String {
        match self {
            Self::Mono(first) => format!("input {} (mono)", first + 1),
            Self::Stereo(first) => format!("stereo {}–{}", first + 1, first + 2),
        }
    }

    fn menu_label(self) -> String {
        let label = self.label();
        if self.legacy().is_some() { label } else { format!("{label} (session only)") }
    }

    fn byte_offsets(self) -> [usize; 2] {
        match self {
            Self::Mono(first) => [first * 4; 2],
            Self::Stereo(first) => [first * 4, (first + 1) * 4],
        }
    }
}

struct CaptureSink {
    timed_next_frame: Option<i64>,
    physical_channels: usize,
    selected_channels: [usize; 2],
    producer: rtrb::Producer<StereoFrame>,
    /// Legacy counter kept for existing sink fixture literals; contiguous
    /// prefix faults now stop capture without dropping middle frames.
    #[allow(dead_code)]
    dropped: Arc<AtomicU64>,
    monitor: Arc<RecordingMonitor>,
    clock: Arc<CaptureClock>,
    done: std::sync::mpsc::SyncSender<()>,
}

impl Drop for CaptureSink {
    fn drop(&mut self) {
        let _ = self.done.try_send(());
    }
}

/// Per-lane bounded sink fed by one shared hardware capture callback.
struct FanoutLane {
    track_id: u64,
    selected_channels: [usize; 2],
    producer: rtrb::Producer<StereoFrame>,
    monitor: Arc<RecordingMonitor>,
    peak: Arc<AtomicU32>,
}

struct CaptureFanoutSink {
    timed_next_frame: Option<i64>,
    physical_channels: usize,
    lanes: Vec<FanoutLane>,
    clock: Arc<CaptureClock>,
    done: std::sync::mpsc::SyncSender<()>,
}

impl Drop for CaptureFanoutSink {
    fn drop(&mut self) {
        let _ = self.done.try_send(());
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptureHookPoint {
    FrameCommitted { frame: usize },
    LaneDelivered { frame: usize },
}

#[cfg(test)]
type TestCaptureHook = Box<dyn FnMut(CaptureHookPoint)>;

#[cfg(test)]
thread_local! {
    static TEST_CAPTURE_HOOK: std::cell::RefCell<Option<TestCaptureHook>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn run_capture_test_hook(point: CaptureHookPoint) {
    TEST_CAPTURE_HOOK.with(|hook| {
        if let Some(hook) = hook.borrow_mut().as_mut() {
            hook(point);
        }
    });
}

struct CaptureWindow {
    recording: bool,
    slice: std::ops::Range<usize>,
    timed_finished: bool,
}

/// First sample at or after the one-shot capture arm boundary, expressed as
/// its buffer index and relative capture timestamp. A buffer that spans the
/// boundary contributes its post-boundary samples instead of being dropped
/// whole.
fn capture_arm_slice(
    captured_start_ns: u64,
    armed_ns: u64,
    len: usize,
    rate: u32,
) -> Option<(usize, u64)> {
    if armed_ns == u64::MAX || len == 0 || rate == 0 {
        return None;
    }
    if captured_start_ns >= armed_ns {
        return Some((0, captured_start_ns));
    }
    let needed = u128::from(armed_ns - captured_start_ns);
    let rate = u128::from(rate);
    let offset = usize::try_from((needed * rate).div_ceil(1_000_000_000)).ok()?;
    if offset >= len {
        return None;
    }
    let first_ns = captured_start_ns.saturating_add(
        u64::try_from(u128::from(offset as u64) * 1_000_000_000 / rate).unwrap_or(u64::MAX),
    );
    Some((offset, first_ns.max(armed_ns)))
}

/// Tick/arm boundary shared by the single and fan-out sinks. The first
/// accepted buffer starts one take generation; later callbacks only append.
fn capture_window(
    clock: &CaptureClock,
    timed_next_frame: &mut Option<i64>,
    len: usize,
    callback_ns: u64,
) -> CaptureWindow {
    let armed_ns = clock.armed_ns.load(Ordering::Acquire);
    let mut recording = armed_ns != u64::MAX;
    let mut slice = 0..len;
    let mut timed_finished = false;
    if let Some(gate) = clock.timed_gate.get() {
        let captured = callback_ns.saturating_sub(clock.input_age_ns.load(Ordering::Relaxed));
        let stamp = clock.live_origin_ns.saturating_add(captured);
        let position = timed_next_frame
            .or_else(|| input_frame_from_record_start(&gate.telemetry, stamp, gate.rate, gate.offset));
        recording = position.is_some();
        if let Some(position) = position {
            slice = input_record_slice(position, len, gate.limit);
            if !slice.is_empty() && timed_next_frame.is_none() {
                let late = position.max(0) as u64;
                if late > u64::from(gate.rate) * CAPTURE_STALL_TIMEOUT.as_secs().max(1) {
                    // A missing device interval must not create an arbitrarily large WAV.
                    clock.note_device_failure();
                    slice = 0..0;
                } else {
                    clock.timed_first_offset.store(late, Ordering::Release);
                }
            }
            let next = position.saturating_add(len as i64);
            if !slice.is_empty() {
                *timed_next_frame = Some(next);
            }
            timed_finished = i128::from(next) >= i128::from(gate.limit);
        }
    } else if recording && clock.first_capture.load(Ordering::Relaxed) == u64::MAX {
        let age = clock.input_age_ns.load(Ordering::Relaxed);
        let captured_start_ns = callback_ns.saturating_sub(age);
        if let Some((offset, first_capture_ns)) =
            capture_arm_slice(captured_start_ns, armed_ns, len, clock.sample_rate)
        {
            slice = offset..len;
            clock.first_callback.store(callback_ns, Ordering::Relaxed);
            clock.first_capture.store(first_capture_ns, Ordering::Release);
        } else {
            recording = false;
            slice = 0..0;
        }
    }
    CaptureWindow {
        recording,
        slice,
        timed_finished,
    }
}

fn capture_frame(bytes: &[u8], [left, right]: [usize; 2]) -> StereoFrame {
    let read = |offset| f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    StereoFrame { left: read(left), right: read(right) }
}

trait CaptureSinkCore: Send + 'static {
    fn clock(&self) -> &Arc<CaptureClock>;
    fn physical_channels(&self) -> usize;
    fn set_physical_channels(&mut self, channels: usize);
    fn minimum_channels(&self) -> usize;
    fn write_at(&mut self, data: &[u8], callback_ns: u64);
    fn set_input_age(&self, age_ns: u64) {
        self.clock().input_age_ns.store(age_ns, Ordering::Relaxed);
    }
}

impl pulseaudio::RecordSink for CaptureSink {
    fn write(&mut self, data: &[u8]) {
        self.write_at(data, self.clock.elapsed_ns());
    }
}

impl CaptureSinkCore for CaptureSink {
    fn clock(&self) -> &Arc<CaptureClock> {
        &self.clock
    }

    fn physical_channels(&self) -> usize {
        self.physical_channels
    }

    fn set_physical_channels(&mut self, channels: usize) {
        self.physical_channels = channels;
    }

    fn minimum_channels(&self) -> usize {
        self.selected_channels[0].max(self.selected_channels[1]) / 4 + 1
    }

    fn write_at(&mut self, data: &[u8], callback_ns: u64) {
        if self.clock.is_stopped() {
            return;
        }
        let stride = self.physical_channels * 4;
        if data.len() < stride {
            return;
        }
        let len = data.len() / stride;
        self.monitor.note_input_buffer(len);
        let window = capture_window(&self.clock, &mut self.timed_next_frame, len, callback_ns);
        let mut peak = 0.0_f32;
        for (index, bytes) in data.chunks_exact(stride).enumerate() {
            if self.clock.is_stopped() {
                break;
            }
            let frame = capture_frame(bytes, self.selected_channels);
            peak = peak.max(frame.left.abs()).max(frame.right.abs());
            let in_window = window.recording && window.slice.contains(&index);
            if in_window {
                if self.producer.is_full() {
                    self.clock.latch_group_fault(0, self.clock.committed_frames());
                    break;
                }
                if !self.clock.commit_frame() {
                    break;
                }
                #[cfg(test)]
                run_capture_test_hook(CaptureHookPoint::FrameCommitted { frame: index });
            }
            // The monitor ring is fed whenever the input is open; the track's
            // monitor node gain (arm) decides whether anyone hears it.
            self.monitor.write(frame);
            if in_window {
                let pushed = self.producer.push(frame).is_ok();
                debug_assert!(pushed, "single capture ring reported space before push");
            }
        }
        if window.timed_finished {
            self.clock.timed_finished.store(true, Ordering::Release);
        }
        self.clock.meter_peak.store(peak.to_bits(), Ordering::Relaxed);
        self.clock.last_buffer_ns.store(callback_ns, Ordering::Release);
    }
}

impl pulseaudio::RecordSink for CaptureFanoutSink {
    fn write(&mut self, data: &[u8]) {
        self.write_at(data, self.clock.elapsed_ns());
    }
}

impl CaptureSinkCore for CaptureFanoutSink {
    fn clock(&self) -> &Arc<CaptureClock> {
        &self.clock
    }

    fn physical_channels(&self) -> usize {
        self.physical_channels
    }

    fn set_physical_channels(&mut self, channels: usize) {
        self.physical_channels = channels;
    }

    fn minimum_channels(&self) -> usize {
        self.lanes
            .iter()
            .map(|lane| lane.selected_channels[0].max(lane.selected_channels[1]) / 4 + 1)
            .max()
            .unwrap_or(1)
    }

    fn write_at(&mut self, data: &[u8], callback_ns: u64) {
        if self.clock.is_stopped() {
            return;
        }
        let stride = self.physical_channels * 4;
        if data.len() < stride {
            return;
        }
        // Only complete interleaved frames enter any lane. A split trailing
        // frame is never redistributed as whole-frame samples.
        let len = data.len() / stride;
        for lane in &self.lanes {
            lane.monitor.note_input_buffer(len);
            // Publish this callback block's current peak, not a latched max.
            lane.peak.store(0, Ordering::Relaxed);
        }
        let window = capture_window(&self.clock, &mut self.timed_next_frame, len, callback_ns);
        let mut peak = 0.0_f32;
        for (index, bytes) in data.chunks_exact(stride).enumerate() {
            if self.clock.is_stopped() {
                break;
            }
            let in_window = window.recording && window.slice.contains(&index);
            if in_window {
                if let Some(full) = self.lanes.iter().find(|lane| lane.producer.is_full()) {
                    // Commit a frame to every lane or none. The first failed
                    // delivery freezes all lanes at the same valid prefix.
                    self.clock
                        .latch_group_fault(full.track_id, self.clock.committed_frames());
                    break;
                }
                if !self.clock.commit_frame() {
                    break;
                }
                #[cfg(test)]
                run_capture_test_hook(CaptureHookPoint::FrameCommitted { frame: index });
            }
            for lane in &mut self.lanes {
                let frame = capture_frame(bytes, lane.selected_channels);
                let lane_peak = frame.left.abs().max(frame.right.abs());
                peak = peak.max(lane_peak);
                let _ = lane
                    .peak
                    .fetch_max(lane_peak.to_bits(), Ordering::Relaxed);
                lane.monitor.write(frame);
                if in_window {
                    let pushed = lane.producer.push(frame).is_ok();
                    debug_assert!(pushed, "fanout ring reported space before push");
                    #[cfg(test)]
                    run_capture_test_hook(CaptureHookPoint::LaneDelivered { frame: index });
                }
            }
        }
        if window.timed_finished {
            self.clock.timed_finished.store(true, Ordering::Release);
        }
        self.clock.meter_peak.store(peak.to_bits(), Ordering::Relaxed);
        self.clock.last_buffer_ns.store(callback_ns, Ordering::Release);
    }
}

fn update_capture_latency(
    stream: &pulseaudio::RecordStream,
    clock: &CaptureClock,
) -> Result<(), pulseaudio::ClientError> {
    let timing = block_on(stream.timing_info())?;
    let bytes = timing.write_offset.saturating_sub(timing.read_offset).max(0) as usize;
    let input_age = Duration::from_micros(timing.source_usec)
        .saturating_add(stream.sample_spec().bytes_to_duration(bytes));
    clock.input_age_ns.store(
        input_age.as_nanos().min(u64::MAX as u128) as u64,
        Ordering::Relaxed,
    );
    Ok(())
}

fn open_pinned_capture<S>(
    source_id: &cpal::DeviceId,
    rate: u32,
    sink: S,
    callback_done: std::sync::mpsc::Receiver<()>,
) -> Result<(PinnedCaptureStream, CaptureReady), String>
where
    S: CaptureSinkCore + pulseaudio::RecordSink,
{
    let source_name = std::ffi::CString::new(source_id.id()).map_err(|e| e.to_string())?;
    let server = pulseaudio::socket_path_from_env().ok_or("pulseaudio capture server unavailable")?;
    let socket = UnixStream::connect(server).map_err(|e| format!("connect recording input: {e}"))?;
    socket.set_read_timeout(Some(CAPTURE_OPEN_TIMEOUT)).map_err(|e| e.to_string())?;
    socket.set_write_timeout(Some(CAPTURE_OPEN_TIMEOUT)).map_err(|e| e.to_string())?;
    let connection = socket.try_clone().map_err(|e| e.to_string())?;
    let handle = PinnedCaptureStream::Pulse {
        _stream: PulseCaptureStream {
            socket,
            callback_done,
            shutdown_started: false,
            callback_retired: false,
        },
    };
    let cookie = pulseaudio::cookie_path_from_env().and_then(|path| fs::read(path).ok());
    let clock = Arc::clone(sink.clock());
    let channels = sink.physical_channels() as u8;
    let (ready, ready_rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new().name("rustie-input-clock".into()).spawn(move || {
        let result = (|| -> Result<(), String> {
            let client = pulseaudio::Client::new_unix(c"Rusty input", connection, cookie)
                .map_err(|e| e.to_string())?;
            let source = block_on(client.source_info_by_name(source_name))
                .map_err(|e| format!("selected source unavailable: {e}"))?;
            if source.monitor_of_sink_index.is_some() {
                return Err("selected source is an output monitor".into());
            }
            if channels != source.sample_spec.channels {
                return Err("the selected input's channel count changed".into());
            }
            let format = pulse::SampleFormat::Float32Le;
            let spec = pulse::SampleSpec { format, channels, sample_rate: rate };
            // Preserve the source's physical channel order and the bounded
            // fragment request that avoids stale PulseAudio pre-roll.
            let fragment_bytes = CAPTURE_FRAGMENT_FRAMES * u32::from(channels) * 4;
            let params = pulse::RecordStreamParams {
                sample_spec: spec,
                channel_map: source.channel_map,
                source_index: Some(source.index),
                buffer_attr: pulse::stream::BufferAttr {
                    max_length: fragment_bytes,
                    fragment_size: fragment_bytes,
                    ..Default::default()
                },
                flags: StreamFlags {
                    start_corked: true,
                    adjust_latency: true,
                    no_remap_channels: true,
                    // CPAL sets the source index but leaves it movable. A
                    // server can rescue the stream onto another microphone.
                    no_move: true,
                    ..Default::default()
                },
                ..Default::default()
            };
            let stream = block_on(client.create_record_stream(params, sink))
                .map_err(|e| e.to_string())?;
            if stream.sink() != source.index
                || stream.sample_spec() != &spec
                || stream.channel_map() != &source.channel_map
            {
                return Err("pulseaudio returned a different recording source or format".into());
            }
            block_on(stream.uncork()).map_err(|e| e.to_string())?;
            block_on(stream.started()).map_err(|e| e.to_string())?;
            update_capture_latency(&stream, &clock).map_err(|e| e.to_string())?;
            if ready.send(Ok(())).is_err() {
                return Ok(());
            }
            loop {
                std::thread::sleep(Duration::from_millis(100));
                update_capture_latency(&stream, &clock).map_err(|e| e.to_string())?;
            }
        })();
        if let Err(error) = result {
            clock.note_device_failure();
            let _ = ready.try_send(Err(error));
        }
    }).map_err(|e| format!("start recording clock: {e}"))?;
    Ok((handle, ready_rx))
}

// The ALSA default PCM can be pinned to a hardware device in the user's
// ALSA configuration. CPAL negotiates this stream without a sound server.
fn open_cpal_capture<S>(
    id: &cpal::DeviceId,
    mut sink: S,
    rate: u32,
    buffer_frames: u32,
) -> Result<PinnedCaptureStream, String>
where
    S: CaptureSinkCore,
{
    use cpal::traits::{DeviceTrait, StreamTrait};

    let jack = id.host() == cpal::HostId::Jack;
    let graph = jack.then(daw_engine::driver::JackGraph::open).flatten();
    let before = graph.as_ref().map(|graph| graph.stream_clients(true));
    let expected_ports = graph.as_ref().and_then(|graph| graph.system_ports(true));
    // Before the width queries below, which open the PCM.
    let card = daw_engine::alsa_reserve::reserve(id)
        .map_err(|error| format!("the input {id} is busy: {error}"))?;
    let device = daw_engine::driver::direct_input_device(id)
        .ok_or_else(|| format!("the selected input {id} is unavailable"))?;
    let opened = device.id().map_err(|error| error.to_string())?;
    let minimum = sink.minimum_channels();
    let channels = if jack {
        let width = expected_ports.as_ref().filter(|ports| !ports.is_empty()).map_or(2, Vec::len);
        if width < minimum {
            return Err(format!("the selected jack input needs {minimum} channels, but only {width} remain"));
        }
        width
    } else {
        // A plug PCM can accept several channel counts. Request stereo for
        // the legacy first pair and the smallest real width for higher inputs.
        let preferred = minimum.max(sink.physical_channels().min(2));
        let width_limit = daw_engine::driver::alsa_input_channels(id, rate);
        if minimum > width_limit.unwrap_or(2) {
            return Err(format!("the selected input {id} no longer has physical channel {minimum}"));
        }
        device.supported_input_configs().map_err(|error| format!("query {id}: {error}"))?
            .filter(|config| config.sample_format() == cpal::SampleFormat::F32
                && (config.min_sample_rate()..=config.max_sample_rate()).contains(&rate))
            .map(|config| usize::from(config.channels()))
            .filter(|&count| count >= minimum && width_limit.is_none_or(|limit| count <= limit))
            .min_by_key(|&count| (count < preferred, count))
            .ok_or_else(|| format!("the selected input {id} no longer supports the requested channels at {rate} Hz"))?
    };
    sink.set_physical_channels(channels);
    let config = cpal::StreamConfig {
        channels: u16::try_from(channels).map_err(|error| error.to_string())?,
        sample_rate: rate,
        buffer_size: if jack { cpal::BufferSize::Default } else { cpal::BufferSize::Fixed(buffer_frames) },
    };
    let clock = Arc::clone(sink.clock());
    let stream = device.build_input_stream_raw(
        config,
        cpal::SampleFormat::F32,
        move |data, info| {
            let timestamp = info.timestamp();
            let age = timestamp.callback.saturating_duration_since(timestamp.capture);
            sink.set_input_age(age.as_nanos() as u64);
            let elapsed = sink.clock().elapsed_ns();
            sink.write_at(data.bytes(), elapsed);
        },
        move |error| {
            if error.kind() == cpal::ErrorKind::Xrun {
                clock.note_xrun();
            } else {
                clock.note_device_failure();
            }
        },
        None,
    ).map_err(|e| format!("open {id}: {e}"))?;
    stream.play().map_err(|e| format!("start {id}: {e}"))?;
    if !daw_engine::driver::opened_device_matches(&opened, id) {
        return Err(format!("the selected input changed while opening {id}"));
    }
    Ok(if jack {
        let route = before.as_ref().and_then(|before| {
            daw_engine::driver::JackRoute::opened(before, true, usize::from(config.channels))
        });
        if let Some(expected) = &expected_ports && !expected.is_empty()
            && !route.as_ref().is_some_and(|route| route.matches_system_ports(expected))
        {
            return Err("the jack capture ports changed or did not match their channel numbers".into());
        }
        PinnedCaptureStream::Jack { _stream: stream, route }
    } else {
        PinnedCaptureStream::Alsa { _stream: stream, _card: card }
    })
}

type CaptureReady = std::sync::mpsc::Receiver<Result<(), String>>;

struct CaptureInput {
    stream: PinnedCaptureStream,
    ready: Option<CaptureReady>,
    consumer: rtrb::Consumer<StereoFrame>,
    dropped: Arc<AtomicU64>,
    clock: Arc<CaptureClock>,
}

impl CaptureInput {
    fn open(
        source: &CaptureSource,
        channels: InputChannelMap,
        rate: u32,
        buffer_frames: u32,
        monitor: Arc<RecordingMonitor>,
    ) -> Result<Self, String> {
        if !channels.supported_by(source.channels) {
            return Err(format!("{} is unavailable on {}", channels.label(), source.label));
        }
        let (producer, consumer) = rtrb::RingBuffer::<StereoFrame>::new(rate as usize * 3);
        let (done, callback_done) = std::sync::mpsc::sync_channel(1);
        let clock = Arc::new(CaptureClock {
            sample_rate: rate,
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        let dropped = Arc::new(AtomicU64::new(0));
        let sink = CaptureSink {
            timed_next_frame: None,
            physical_channels: source.channels,
            selected_channels: channels.byte_offsets(),
            producer,
            dropped: Arc::clone(&dropped),
            monitor,
            done,
            clock: Arc::clone(&clock),
        };
        let (stream, ready) = match source.id.host() {
            cpal::HostId::Alsa | cpal::HostId::Jack => (open_cpal_capture(&source.id, sink, rate, buffer_frames)?, None),
            _ => {
                let (stream, ready) = open_pinned_capture(&source.id, rate, sink, callback_done)?;
                (stream, Some(ready))
            }
        };
        Ok(Self { stream, ready, consumer, dropped, clock })
    }

    fn poll_ready(&mut self) -> Result<bool, String> {
        poll_capture_ready(&mut self.ready, &self.clock)
    }

    fn wait_ready(&mut self) -> Result<(), String> {
        wait_capture_ready(&mut self.ready, &self.clock)
    }

    fn prepare_take(
        self,
        path: &Path,
        rate: u32,
        channels: InputChannelMap,
        passes: Option<Arc<LoopPasses>>,
    ) -> Result<CaptureSession, String> {
        let stopped = Arc::new(AtomicBool::new(false));
        let preview = Arc::new(CapturePreview::new());
        let writer_stop = Arc::clone(&stopped);
        let writer = spawn_wav_writer_until(
            partial_path(path), self.consumer, move || writer_stop.load(Ordering::Acquire), rate,
            channels.wav_channels(),
            Arc::clone(&preview), Some(Arc::clone(&self.clock)), passes,
        )?;
        Ok(CaptureSession {
            stream: self.stream,
            stopped,
            writer,
            dropped: self.dropped,
            clock: self.clock,
            preview,
        })
    }
}

struct CaptureSession {
    stream: PinnedCaptureStream,
    stopped: Arc<AtomicBool>,
    writer: std::thread::JoinHandle<Result<FinalizedRecording, String>>,
    dropped: Arc<AtomicU64>,
    clock: Arc<CaptureClock>,
    preview: Arc<CapturePreview>,
}

fn abort_capture_session(parts: CaptureSession, path: &Path) {
    parts.clock.request_stop();
    parts.clock.begin_teardown();
    drop(parts.stream);
    parts.clock.latch_end_after_stream_closed();
    parts.stopped.store(true, Ordering::Release);
    let _ = parts.writer.join();
    let _ = fs::remove_file(partial_path(path));
}

fn poll_capture_ready(
    ready: &mut Option<CaptureReady>,
    clock: &CaptureClock,
) -> Result<bool, String> {
    if let Some(channel) = ready {
        match channel.try_recv() {
            Ok(result) => {
                result?;
                *ready = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty)
                if clock.origin.elapsed() < CAPTURE_OPEN_TIMEOUT =>
            {
                return Ok(false);
            }
            Err(error) => return Err(format!("wait for recording input: {error}")),
        }
    }
    if clock.failed.load(Ordering::Acquire) {
        return Err("input device disconnected".into());
    }
    let last_buffer_ns = clock.last_buffer_ns.load(Ordering::Acquire);
    let elapsed = if last_buffer_ns == u64::MAX {
        clock.elapsed_ns()
    } else {
        clock.elapsed_ns().saturating_sub(last_buffer_ns)
    };
    if elapsed >= CAPTURE_STALL_TIMEOUT.as_nanos() as u64 {
        return Err("input device stopped delivering frames".into());
    }
    Ok(true)
}

fn wait_capture_ready(
    ready: &mut Option<CaptureReady>,
    clock: &CaptureClock,
) -> Result<(), String> {
    if let Some(channel) = ready.take() {
        channel
            .recv_timeout(CAPTURE_OPEN_TIMEOUT)
            .map_err(|error| format!("wait for recording input: {error}"))??;
    }
    poll_capture_ready(ready, clock).map(|_| ())
}

struct FanoutLaneConsumer {
    track_id: u64,
    channels: InputChannelMap,
    consumer: rtrb::Consumer<StereoFrame>,
    dropped: Arc<AtomicU64>,
    peak: Arc<AtomicU32>,
}

/// One multichannel hardware stream feeding independent bounded sinks.
struct FanoutCaptureInput {
    stream: Option<PinnedCaptureStream>,
    ready: Option<CaptureReady>,
    lanes: Vec<FanoutLaneConsumer>,
    clock: Arc<CaptureClock>,
}

#[cfg(test)]
thread_local! {
    /// Test-only device boundary: when Some, `FanoutCaptureInput::open`
    /// returns the preallocated sinks here so private two-source tests can
    /// feed deterministic interleaved frames without a sound server.
    static TEST_FANOUT_QUEUE: std::cell::RefCell<Option<Vec<CaptureFanoutSink>>> =
        const { std::cell::RefCell::new(None) };
    static TEST_FANOUT_ERROR: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
    static TEST_FANOUT_PREPARE_ERROR: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
    static TEST_JACK_RESTORE_EVENTS: std::cell::RefCell<Vec<Vec<Vec<String>>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static TEST_JACK_RESTORE_ERROR: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
    static TEST_TRANSPORT_ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_TRANSPORT_STARTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static TEST_EVENTS: std::cell::RefCell<Vec<&'static str>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn test_event(label: &'static str) {
    TEST_EVENTS.with(|events| events.borrow_mut().push(label));
}

impl FanoutCaptureInput {
    fn open(
        source: &CaptureSource,
        specs: Vec<(u64, InputChannelMap, Arc<RecordingMonitor>)>,
        rate: u32,
        buffer_frames: u32,
    ) -> Result<Self, String> {
        if specs.is_empty() {
            return Err("no armed tracks to capture".into());
        }
        for (_, channels, _) in &specs {
            if !channels.supported_by(source.channels) {
                return Err(format!("{} is unavailable on {}", channels.label(), source.label));
            }
        }
        let clock = Arc::new(CaptureClock {
            sample_rate: rate,
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        #[cfg(test)]
        let fake_fanout = TEST_FANOUT_QUEUE.with(|queue| queue.borrow().is_some());
        #[cfg(not(test))]
        let fake_fanout = false;
        if fake_fanout {
            #[cfg(test)]
            {
                if let Some(error) = TEST_FANOUT_ERROR.with(|slot| slot.borrow_mut().take()) {
                    test_event("open_failed");
                    return Err(error);
                }
                test_event("open");
            }
        }
        let ring_frames = rate as usize * 3;
        let (done, callback_done) = std::sync::mpsc::sync_channel(1);
        let mut producers = Vec::with_capacity(specs.len());
        let mut consumers = Vec::with_capacity(specs.len());
        for (track_id, channels, monitor) in specs {
            let (producer, consumer) = rtrb::RingBuffer::<StereoFrame>::new(ring_frames);
            let dropped = Arc::new(AtomicU64::new(0));
            let peak = Arc::new(AtomicU32::new(0));
            producers.push(FanoutLane {
                track_id,
                selected_channels: channels.byte_offsets(),
                producer,
                monitor,
                peak: Arc::clone(&peak),
            });
            consumers.push(FanoutLaneConsumer {
                track_id,
                channels,
                consumer,
                dropped,
                peak,
            });
        }
        let sink = CaptureFanoutSink {
            timed_next_frame: None,
            physical_channels: source.channels,
            lanes: producers,
            clock: Arc::clone(&clock),
            done,
        };
        #[cfg(test)]
        if fake_fanout {
            TEST_FANOUT_QUEUE.with(|queue| {
                queue
                    .borrow_mut()
                    .as_mut()
                    .expect("fanout queue")
                    .push(sink);
            });
            let fake_stream = if source.id.host() == cpal::HostId::Jack {
                PinnedCaptureStream::TestJack {
                    route: Mutex::new(None),
                }
            } else {
                PinnedCaptureStream::Test
            };
            return Ok(Self {
                stream: Some(fake_stream),
                ready: None,
                lanes: consumers,
                clock,
            });
        }
        let (stream, ready) = match source.id.host() {
            cpal::HostId::Alsa | cpal::HostId::Jack => {
                (open_cpal_capture(&source.id, sink, rate, buffer_frames)?, None)
            }
            _ => {
                let (stream, ready) = open_pinned_capture(&source.id, rate, sink, callback_done)?;
                (stream, Some(ready))
            }
        };
        Ok(Self {
            stream: Some(stream),
            ready,
            lanes: consumers,
            clock,
        })
    }

    fn wait_ready(&mut self) -> Result<(), String> {
        wait_capture_ready(&mut self.ready, &self.clock)
    }

    fn restore_jack_route(
        &self,
        previous: Option<&daw_engine::driver::JackRoute>,
    ) -> Result<(), String> {
        if let Some(previous) = previous {
            let stream = self
                .stream
                .as_ref()
                .ok_or("the shared input stream is unavailable for JACK route restoration")?;
            stream.restore_jack_route(Some(previous))?;
        }
        Ok(())
    }

    fn jack_route(&self) -> Option<daw_engine::driver::JackRoute> {
        self.stream.as_ref()?.jack_route()
    }

    fn prepare_takes(
        self,
        paths: &[PathBuf],
        rate: u32,
    ) -> Result<PreparedGroupCapture, String> {
        if paths.len() != self.lanes.len() {
            return Err("capture target count does not match the opened stream".into());
        }
        #[cfg(test)]
        if let Some(error) = TEST_FANOUT_PREPARE_ERROR.with(|slot| slot.borrow_mut().take()) {
            test_event("prepare_failed");
            return Err(error);
        }
        let FanoutCaptureInput {
            stream,
            ready,
            lanes,
            clock,
        } = self;
        let _ = ready;
        let stopped = Arc::new(AtomicBool::new(false));
        match spawn_fanout_writers(lanes, &clock, paths, rate, &stopped) {
            Ok(prepared) => {
                #[cfg(test)]
                test_event("writers");
                Ok(PreparedGroupCapture {
                    stream,
                    stop: stopped,
                    clock,
                    lanes: prepared,
                })
            }
            Err((error, started)) => {
                // Close the shared stream first; then every writer can drain
                // and exit without publishing a partial take.
                clock.request_stop();
                clock.begin_teardown();
                drop(stream);
                clock.latch_end_after_stream_closed();
                stopped.store(true, Ordering::Release);
                for lane in started {
                    let _ = lane.worker.join();
                    let _ = fs::remove_file(partial_path(&lane.path));
                }
                Err(error)
            }
        }
    }
}

/// Claim one `.partial` path and start each lane writer. On a startup
/// failure the already started writers are returned for the caller to stop
/// and clean without publishing anything.
fn spawn_fanout_writers(
    lanes: Vec<FanoutLaneConsumer>,
    clock: &Arc<CaptureClock>,
    paths: &[PathBuf],
    rate: u32,
    stopped: &Arc<AtomicBool>,
) -> Result<Vec<PreparedGroupLane>, (String, Vec<PreparedGroupLane>)> {
    let mut prepared = Vec::with_capacity(paths.len());
    let mut failure = None;
    for (lane, path) in lanes.into_iter().zip(paths.iter().cloned()) {
        if failure.is_some() {
            continue;
        }
        let writer_stop = Arc::clone(stopped);
        let preview = Arc::new(CapturePreview::new());
        let writer = spawn_wav_writer_until(
            partial_path(&path),
            lane.consumer,
            move || writer_stop.load(Ordering::Acquire),
            rate,
            lane.channels.wav_channels(),
            Arc::clone(&preview),
            Some(Arc::clone(clock)),
            None,
        );
        match writer {
            Ok(worker) => prepared.push(PreparedGroupLane {
                track_id: lane.track_id,
                path,
                worker,
                dropped: lane.dropped,
                peak: lane.peak,
                preview,
            }),
            Err(error) => failure = Some(error),
        }
    }
    match failure {
        Some(error) => Err((error, prepared)),
        None => Ok(prepared),
    }
}

struct PreparedGroupLane {
    track_id: u64,
    path: PathBuf,
    worker: std::thread::JoinHandle<Result<FinalizedRecording, String>>,
    dropped: Arc<AtomicU64>,
    peak: Arc<AtomicU32>,
    preview: Arc<CapturePreview>,
}

struct PreparedGroupCapture {
    stream: Option<PinnedCaptureStream>,
    stop: Arc<AtomicBool>,
    clock: Arc<CaptureClock>,
    lanes: Vec<PreparedGroupLane>,
}

struct CaptureTargetPlan {
    track_id: u64,
    source: CaptureSource,
    channels: InputChannelMap,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RecordDispatch {
    Audio {
        targets: Vec<u64>,
        arm_selected: bool,
    },
    Midi {
        track_id: u64,
        arm_selected: bool,
    },
}

/// Every armed ordinary audio track in project order. Selection never changes
/// this set.
fn armed_audio_track_ids(project: &Project) -> Vec<u64> {
    project
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Audio && track.armed)
        .map(|track| track.id)
        .collect()
}

fn armed_midi_track_ids(project: &Project) -> Vec<u64> {
    project
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Midi && track.armed)
        .map(|track| track.id)
        .collect()
}

impl PreparedGroupCapture {
    /// Drop the capture stream, stop every writer and remove unpublished
    /// partials after a failed start.
    fn abort(mut self) {
        self.clock.request_stop();
        self.clock.begin_teardown();
        drop(self.stream);
        self.stop.store(true, Ordering::Release);
        for lane in self.lanes.drain(..) {
            let _ = lane.worker.join();
            let _ = fs::remove_file(partial_path(&lane.path));
        }
    }
}

fn arm_capture(clock: &CaptureClock) -> u64 {
    let armed_ns = clock.elapsed_ns();
    clock.armed_ns.store(armed_ns, Ordering::Release);
    armed_ns
}

/// Takes are written under a `.partial` suffix and only renamed after the WAV
/// header has been finalized. A crash, full disk or writer error therefore
/// leaves a clearly unfinished file instead of a plausible complete take.
fn partial_path(path: &Path) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(".partial");
    PathBuf::from(value)
}

fn rename_take_noreplace(partial: &Path, final_path: &Path) -> std::io::Result<()> {
    let partial = std::ffi::CString::new(partial.as_os_str().as_bytes())?;
    let destination = std::ffi::CString::new(final_path.as_os_str().as_bytes())?;
    // SAFETY: both paths are live, nul-terminated C strings. The kernel
    // atomically refuses to replace an existing destination.
    let status = unsafe {
        libc::renameat2(libc::AT_FDCWD, partial.as_ptr(), libc::AT_FDCWD,
            destination.as_ptr(), libc::RENAME_NOREPLACE)
    };
    if status != 0 { return Err(std::io::Error::last_os_error()); }
    Ok(())
}

fn publish_take(
    partial: &Path,
    final_path: &Path,
    rename: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    match rename(partial, final_path) {
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP)) => {
            // Some filesystems reject RENAME_NOREPLACE. A link publishes the
            // finished inode atomically and still refuses an occupied name.
            let original = fs::symlink_metadata(partial)?;
            if !original.is_file() {
                return Err(std::io::Error::other("the partial take is no longer a regular file"));
            }
            fs::hard_link(partial, final_path)?;
            let identity = (original.dev(), original.ino());
            let published = fs::symlink_metadata(final_path)?;
            if (published.dev(), published.ino()) != identity {
                return Err(std::io::Error::other("the published take path changed"));
            }
            let cleanup = fs::symlink_metadata(partial).and_then(|current| {
                if (current.dev(), current.ino()) != identity {
                    return Err(std::io::Error::other("the partial take path changed"));
                }
                fs::remove_file(partial)
            });
            if let Err(error) = cleanup {
                eprintln!("Published the take at {} but could not remove {}: {error}",
                    final_path.display(), partial.display());
            }
            Ok(())
        }
        outcome => outcome,
    }
}

fn finalize_take(partial: &Path, final_path: &Path) -> Result<(), String> {
    publish_take(partial, final_path, rename_take_noreplace).map_err(|error| format!(
        "recording finished but could not be published ({} → {}): {error}",
        partial.display(), final_path.display()
    ))
}

/// Convert a sample count at a constant tempo to musical ticks.
#[cfg(test)]
fn frames_to_ticks(frames: u64, rate: u32, bpm: f64) -> i64 {
    if rate == 0 {
        return 0;
    }
    ((frames as f64 / f64::from(rate)) * bpm * PPQ as f64 / 60.0)
        .round()
        .clamp(0.0, i64::MAX as f64) as i64
}

#[derive(Clone)]
struct CaptureSource {
    id: cpal::DeviceId,
    label: String,
    channels: usize,
}

const ALSA_DEFAULT_INPUT: &str = "alsa:default";
const JACK_DEFAULT_INPUT: &str = "jack:input";

impl CaptureSource {
    fn saved_id(&self) -> std::borrow::Cow<'_, str> {
        match self.id.host() {
            cpal::HostId::Alsa if self.id.id() == "default" => ALSA_DEFAULT_INPUT.into(),
            cpal::HostId::Alsa => self.id.to_string().into(),
            cpal::HostId::Jack => JACK_DEFAULT_INPUT.into(),
            _ => self.id.id().into(),
        }
    }
}

fn capture_sources_for_backend(backend: Backend, pulse: Result<Vec<CaptureSource>, String>) -> Result<Vec<CaptureSource>, String> {
    if backend != Backend::Alsa { return pulse; }
    let mut sources = pulse.unwrap_or_default();
    sources.push(CaptureSource {
        id: cpal::DeviceId::new(cpal::HostId::Alsa, "default"),
        label: "ALSA default PCM (stereo)".into(),
        channels: 2,
    });
    Ok(sources)
}

fn is_physical_capture_source(id: &str, label: &str) -> bool {
    // PulseAudio source names ending in ".monitor" belong to sinks. The label
    // is user-facing and may be renamed or localized.
    !id.ends_with(".monitor") && !label.to_ascii_lowercase().starts_with("monitor of ")
}

fn select_capture_source<'a>(
    requested: Option<&cpal::DeviceId>,
    sources: &'a [CaptureSource],
) -> Result<&'a CaptureSource, String> {
    if let Some(id) = requested {
        return sources.iter().find(|source| source.id == *id).ok_or_else(|| {
            "the selected recording device is unavailable. choose a new input in devices.".into()
        });
    }
    sources
        .iter()
        .find(|source| source.label.to_lowercase().contains("air 192"))
        .or_else(|| sources.first())
        .ok_or_else(|| {
            "no recording input found. check devices and the selected audio server.".into()
        })
}

fn select_track_capture_source<'a>(
    stable_id: Option<&str>,
    legacy_label: Option<&str>,
    sources: &'a [CaptureSource],
) -> Result<&'a CaptureSource, String> {
    if let Some(id) = stable_id {
        // Earlier Devices panels wrote an unqualified default for direct routes.
        // Accept it only with its original label, after trying exact stored IDs.
        return sources.iter().find(|source| source.saved_id() == id).or_else(|| {
            sources.iter().find(|source| {
                matches!(source.saved_id().as_ref(), ALSA_DEFAULT_INPUT | JACK_DEFAULT_INPUT)
                    && source.id.id() == id && (legacy_label == Some(source.label.as_str())
                        || (source.saved_id() == JACK_DEFAULT_INPUT && legacy_label == Some("JACK capture (stereo)")))
            })
        }).ok_or_else(|| {
            "the selected recording device is unavailable. choose a new input in devices.".into()
        });
    }
    let Some(label) = legacy_label else {
        return select_capture_source(None, sources);
    };
    let mut matches = sources.iter().filter(|source| source.label == label
        || (source.saved_id() == JACK_DEFAULT_INPUT && label == "JACK capture (stereo)"));
    match (matches.next(), matches.next()) {
        (Some(source), None) => Ok(source),
        _ => Err("the saved recording label is missing or ambiguous. choose its input in devices.".into()),
    }
}

enum TrackInputStatus<'a> {
    Selected,
    Ready { peak: f32 },
    Unavailable(&'a str),
}

struct InputProbe {
    source_id: cpal::DeviceId,
    channels: InputChannelMap,
    rate: u32,
    input: Result<CaptureInput, String>,
    attempted_at: Instant,
}

impl InputProbe {
    fn matches(&self, source: &CaptureSource, channels: InputChannelMap, rate: u32) -> bool {
        self.source_id == source.id && self.channels == channels && self.rate == rate
    }
}

fn jack_capture_source(physical_channels: usize) -> CaptureSource {
    CaptureSource {
        id: cpal::DeviceId::new(cpal::HostId::Jack, "input"),
        label: if physical_channels == 2 { "JACK capture (stereo)" } else { "JACK capture" }.into(),
        // Retain a stereo manual patch point on unnumbered or empty graphs.
        channels: if physical_channels == 0 { 2 } else { physical_channels },
    }
}

fn alsa_capture_source(device: daw_engine::driver::DeviceChoice, rate: u32) -> CaptureSource {
    CaptureSource {
        label: format!("ALSA · {}", device.label),
        channels: daw_engine::driver::alsa_input_channels(&device.id, rate)
            .or_else(|| daw_engine::alsa_reserve::declared_capture_channels(&device.id))
            .unwrap_or(2),
        id: device.id,
    }
}

impl Studio {
    fn discover_capture_devices(backend: Backend, rate: u32) -> Result<Vec<CaptureSource>, String> {
        if backend == Backend::Jack {
            let graph = daw_engine::driver::JackGraph::open()
                .ok_or("jack input unavailable. start the server and check its capture ports.")?;
            let channels = graph.system_ports(true).map_or(0, |ports| ports.len());
            return Ok(vec![jack_capture_source(channels)]);
        }
        let mut sources = capture_sources_for_backend(backend, Self::available_input_devices())?;
        if backend == Backend::Alsa {
            sources.extend(daw_engine::driver::direct_input_devices(cpal::HostId::Alsa).into_iter()
                .filter(|device| device.id.id() != "default")
                .map(|device| alsa_capture_source(device, rate)));
            if let Some(default) = sources.iter_mut().find(|source| source.saved_id() == ALSA_DEFAULT_INPUT) {
                default.channels = daw_engine::driver::alsa_input_channels(&default.id, rate).unwrap_or(2);
            }
        }
        Ok(sources)
    }

    fn available_input_devices() -> Result<Vec<CaptureSource>, String> {
        let server = pulseaudio::socket_path_from_env()
            .ok_or("pulseaudio server socket unavailable")?;
        let socket = UnixStream::connect(server).map_err(|err| err.to_string())?;
        socket.set_read_timeout(Some(CAPTURE_OPEN_TIMEOUT)).map_err(|err| err.to_string())?;
        socket.set_write_timeout(Some(CAPTURE_OPEN_TIMEOUT)).map_err(|err| err.to_string())?;
        let connection = socket.try_clone().map_err(|err| err.to_string())?;
        let cookie = pulseaudio::cookie_path_from_env().and_then(|path| fs::read(path).ok());
        let sources = (|| {
            let client = pulseaudio::Client::new_unix(c"Rusty input discovery", connection, cookie)?;
            block_on(client.list_sources())
        })();
        // Explicitly close the socket so the client's reactor cannot outlive
        // this short-lived discovery request.
        let _ = socket.shutdown(std::net::Shutdown::Both);
        let sources = sources.map_err(|err| err.to_string())?;
        Ok(sources.into_iter().filter_map(|source| {
            let id = source.name.to_str().ok()?;
            let label = source.description.as_deref()
                .and_then(|description| description.to_str().ok()).unwrap_or(id);
            (source.monitor_of_sink_index.is_none() && is_physical_capture_source(id, label))
                .then(|| CaptureSource {
                    id: cpal::DeviceId::new(cpal::HostId::PulseAudio, id),
                    label: label.to_owned(),
                    channels: usize::from(source.sample_spec.channels),
                })
        }).collect())
    }

    /// The last known inputs for the selected backend. Discovery runs on a helper thread;
    /// the UI thread only collects finished results, so opening an input
    /// drop-down or redrawing a meter never waits on the sound server.
    fn capture_device_cache(&mut self) -> Option<&Result<Vec<CaptureSource>, String>> {
        if self.settings.calibration_job.is_some() {
            return self.capture_devices.as_ref().map(|(_, result)| result);
        }
        if let Some(receiver) = &self.capture_refresh {
            match receiver.try_recv() {
                Ok(mut result) => {
                    if let Ok(devices) = &mut result
                        && let Some((_, Ok(previous))) = &self.capture_devices
                    {
                        for source in devices.iter_mut().filter(|source| source.channels == 0) {
                            if let Some(known) = previous.iter().find(|known| known.id == source.id) {
                                source.channels = known.channels;
                            }
                        }
                    }
                    self.capture_devices = Some((Instant::now(), result));
                    self.capture_refresh = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.capture_refresh = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        // JACK exposes one logical input per server. Reuse its successful
        // discovery while this backend is selected. Opening still checks
        // server availability.
        let stale = self.capture_devices.as_ref().is_none_or(|(checked, result)| {
            checked.elapsed() >= INPUT_DISCOVERY_INTERVAL
                && (self.backend != Backend::Jack || result.is_err())
        });
        if stale && self.capture_refresh.is_none() {
            let (sender, receiver) = std::sync::mpsc::channel();
            let backend = self.backend;
            let rate = self.sample_rate;
            let spawned = std::thread::Builder::new()
                .name("rusty-input-discovery".into())
                .spawn(move || {
                    let _ = sender.send(Self::discover_capture_devices(backend, rate));
                });
            if spawned.is_ok() {
                self.capture_refresh = Some(receiver);
            }
        }
        self.capture_devices.as_ref().map(|(_, result)| result)
    }

    /// Wait (bounded) for the first input discovery. Only for the explicit
    /// REC press, which needs a device; never called while drawing.
    fn capture_devices_now(&mut self) {
        let deadline = Instant::now() + CAPTURE_OPEN_TIMEOUT;
        while self.capture_devices.is_none() && Instant::now() < deadline {
            self.capture_device_cache();
            if self.capture_refresh.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn track_capture_settings(
        &self,
        track_id: Option<u64>,
    ) -> Result<(&CaptureSource, InputChannelMap), String> {
        let devices = self.capture_devices.as_ref()
            .ok_or("recording inputs have not been discovered")?.1.as_ref()
            .map_err(|error| format!("cannot query recording inputs: {error}"))?;
        let track = track_id.and_then(|id| self.project.tracks.iter().find(|track| {
            track.id == id && track.kind == TrackKind::Audio
        }));
        let source = select_track_capture_source(
            track.and_then(|track| track.record_input_id.as_deref()),
            track.and_then(|track| track.record_input.as_deref()),
            devices,
        )?;
        let channels = track.map_or(InputChannelMap::default(), |track| {
            self.live_input_channels(track)
        }).for_source(source.channels);
        if !channels.supported_by(source.channels) {
            return Err(format!("{} is unavailable on {}", channels.label(), source.label));
        }
        Ok((source, channels))
    }

    fn track_input_status(&self, track_id: u64) -> TrackInputStatus<'_> {
        if let Some(track) = self.project.tracks.iter().find(|track| track.id == track_id)
            && let Some(tap) = track.input_tap
        {
            if let AudioInputTap::Track { track_id: source, .. } = tap
                && !self.project.tracks.iter().any(|track| track.id == source)
            {
                return TrackInputStatus::Unavailable("the selected source track is unavailable");
            }
            let node = if tap == AudioInputTap::Master { Some(MASTER_ID) } else { Self::tap_input_node(track_id).ok() };
            return node.and_then(|node| self.driver.as_ref()?.telemetry().node_peaks.peak_of(node))
                .map_or(TrackInputStatus::Selected, |peak| TrackInputStatus::Ready { peak });
        }
        if let Some(recording) = self.recorder.as_ref() {
            if let Some(peak) = recording.preview.lane_peak(track_id) {
                return TrackInputStatus::Ready { peak };
            }
            if recording.track_id == track_id {
                return TrackInputStatus::Ready {
                    peak: f32::from_bits(recording.clock.meter_peak.load(Ordering::Relaxed)),
                };
            }
        }
        #[cfg(feature = "native-pipewire")]
        if let Some(capture) = self.current_audio_driver().and_then(AudioDriver::pipewire_capture) {
            return if self.project.tracks.iter().find(|track| track.id == track_id)
                .and_then(|track| pipewire_track_channels(&self.pipewire, track)).is_none()
            {
                TrackInputStatus::Unavailable("The track selects a different input from the native stereo endpoint")
            } else if capture.available() {
                TrackInputStatus::Ready { peak: capture.monitor().last_peak() }
            } else {
                TrackInputStatus::Unavailable("The native stereo input has no capture buffers")
            };
        }
        if let Some((_, Err(error))) = &self.capture_devices
            && self.input_probes.contains_key(&track_id)
        {
            return TrackInputStatus::Unavailable(error);
        }
        let Some(probe) = self.input_probes.get(&track_id) else {
            if self.capture_devices.is_some() && self.track_capture_settings(Some(track_id)).is_err() {
                return TrackInputStatus::Unavailable("the selected input or channel is unavailable");
            }
            return TrackInputStatus::Selected;
        };
        match &probe.input {
            Ok(input) if input.ready.is_none()
                && input.clock.last_buffer_ns.load(Ordering::Acquire) != u64::MAX =>
            {
                TrackInputStatus::Ready {
                    peak: f32::from_bits(input.clock.meter_peak.load(Ordering::Relaxed)),
                }
            }
            Ok(_) => TrackInputStatus::Selected,
            Err(error) => TrackInputStatus::Unavailable(error),
        }
    }

    /// Audio tracks whose input should be open: every armed one (to be heard)
    /// and the selected one (for its input meter).
    fn wanted_input_tracks(&self) -> Vec<u64> {
        self.project
            .tracks
            .iter()
            .filter(|track| {
                track.kind == TrackKind::Audio && track.input_tap.is_none()
                    && (track.armed || self.selected_track == Some(track.id))
            })
            .map(|track| track.id)
            .collect()
    }

    fn check_capture_owner(&self, source: &CaptureSource, track_id: u64) -> Result<(), String> {
        if source.id.host() != cpal::HostId::Alsa {
            return Ok(());
        }
        let monitor_owner = self.input_probes.iter().find_map(|(&id, probe)| {
            (id != track_id && probe.source_id == source.id && probe.input.is_ok()).then_some(id)
        });
        let recording_owner = self.recorder.as_ref().and_then(|rec| {
            matches!(rec.input_stream, Some(PinnedCaptureStream::Alsa { .. })).then_some(rec.track_id)
        });
        if let Some(owner) = recording_owner.or(monitor_owner) {
            return Err(format!("track {owner} already owns the alsa input. finish its take or disarm it and select this track."));
        }
        Ok(())
    }

    fn open_track_capture(&mut self, track_id: u64, source: &CaptureSource, channels: InputChannelMap, monitor: Arc<RecordingMonitor>) -> Result<CaptureInput, String> {
        let input = CaptureInput::open(source, channels, self.sample_rate, self.buffer_frames, monitor)?;
        let saved = self.audio_health.jack_capture_to_restore.get(&track_id).cloned();
        input.stream.restore_jack_route(saved.as_ref())?;
        // Keep the desired route for this track after restoration. It is
        // needed again when this stream is retired on Stop or a later take.
        if let Some(route) = input.stream.jack_route() {
            self.audio_health.jack_capture_to_restore.insert(track_id, route);
        }
        Ok(input)
    }

    fn clear_track_capture_recovery(&mut self, track_id: u64) {
        if let Some(previous) = self.audio_health.jack_capture_to_restore.remove(&track_id)
            && self.audio_health.missing_jack_capture.as_ref().is_some_and(|missing| missing.same_stream(&previous))
        {
            self.audio_health.missing_jack_capture = None;
        }
        self.input_probes.remove(&track_id);
    }

    fn recording_jack_lane_ids(recording: &ActiveRecording) -> Vec<u64> {
        let mut tracks = vec![recording.track_id];
        tracks.extend(recording.preview.secondary_track_ids());
        tracks.extend(recording.preview.lane_peak_track_ids());
        tracks.sort_unstable();
        tracks.dedup();
        tracks
    }

    fn recording_lane_track_ids(&self) -> Vec<u64> {
        self.recorder
            .as_ref()
            .map_or_else(Vec::new, Self::recording_jack_lane_ids)
    }

    fn remember_jack_capture_route(
        &mut self,
        track_ids: impl IntoIterator<Item = u64>,
        route: &daw_engine::driver::JackRoute,
    ) {
        for track_id in track_ids {
            self.audio_health
                .jack_capture_to_restore
                .insert(track_id, route.clone());
        }
    }

    fn saved_jack_capture_peers(&self, track_id: u64) -> Option<Vec<Vec<String>>> {
        if let Some(route) = self.audio_health.jack_capture_to_restore.get(&track_id) {
            return Some(route.peer_channels());
        }
        if let Some(recording) = self.recorder.as_ref()
            && Self::recording_jack_lane_ids(recording).contains(&track_id)
            && let Some(route) = recording
                .input_stream
                .as_ref()
                .and_then(PinnedCaptureStream::jack_route)
        {
            return Some(route.peer_channels());
        }
        self.input_probes
            .get(&track_id)
            .and_then(|probe| probe.input.as_ref().ok())
            .and_then(|input| input.stream.jack_route())
            .map(|route| route.peer_channels())
    }

    fn poll_track_input(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            let mut canceled = self.pending_queued_resume.take().is_some();
            if self
                .recorder
                .as_ref()
                .is_some_and(|recording| recording.preview.has_queued())
            {
                if let Some(recording) = self.recorder.as_ref() {
                    recording.preview.set_queued(None);
                }
                canceled = true;
            }
            if canceled {
                self.status = "queued recording canceled".into();
            }
        }
        if self.settings.calibration_job.is_some() {
            return;
        }
        let recording_tracks = self.recording_lane_track_ids();
        let wanted = self.wanted_input_tracks();
        #[cfg(feature = "native-pipewire")]
        if self.current_audio_driver().and_then(AudioDriver::pipewire_capture).is_some() {
            self.input_probes.clear();
            if !wanted.is_empty() { ctx.request_repaint_after(Duration::from_millis(50)); }
            return;
        }
        // Close inputs nobody needs any more (disarmed and deselected), and
        // retire any competing probe for a lane owned by the active take.
        // Keep each retired JACK probe's peer mapping for the next open.
        let retired_routes: Vec<(u64, daw_engine::driver::JackRoute)> = self
            .input_probes
            .iter()
            .filter(|(id, _)| !wanted.contains(id) || recording_tracks.contains(id))
            .filter_map(|(&track_id, probe)| {
                let route = probe
                    .input
                    .as_ref()
                    .ok()?
                    .stream
                    .jack_route()?;
                Some((track_id, route))
            })
            .collect();
        for (track_id, route) in retired_routes {
            self.remember_jack_capture_route([track_id], &route);
        }
        self.input_probes
            .retain(|id, _| wanted.contains(id) && !recording_tracks.contains(id));
        if wanted.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(50));
        self.capture_device_cache();
        for track_id in wanted {
            // The recorder owns the single shared stream for every active lane.
            if recording_tracks.contains(&track_id) {
                continue;
            }
            let Ok((source, channels)) = self.track_capture_settings(Some(track_id)) else {
                continue;
            };
            let source = source.clone();
            if source.id.host() == cpal::HostId::Jack && self.audio_health.missing_jack_capture.is_some() {
                continue;
            }
            let mut probe = self.input_probes.remove(&track_id);
            if let Some(current) = probe.as_mut().filter(|probe| {
                probe.matches(&source, channels, self.sample_rate)
            }) {
                if let Ok(input) = &mut current.input {
                    if let Err(error) = input.poll_ready() {
                        if let Some(route) = input.stream.jack_route() {
                            self.audio_health.missing_jack_capture = Some(route.clone());
                            self.audio_health.jack_capture_to_restore.insert(track_id, route);
                        }
                        current.input = Err(error);
                        current.attempted_at = Instant::now();
                    }
                    self.input_probes.insert(track_id, probe.unwrap());
                    continue;
                }
                if current.attempted_at.elapsed() < INPUT_DISCOVERY_INTERVAL {
                    self.input_probes.insert(track_id, probe.unwrap());
                    continue;
                }
            }
            // Retire the old connection before opening a new one, even if the
            // user is moving quickly between inputs.
            drop(probe);
            let monitor = Arc::clone(
                self.track_monitors
                    .entry(track_id)
                    .or_insert_with(|| Arc::new(RecordingMonitor::new())),
            );
            let input = self.check_capture_owner(&source, track_id).and_then(|()| {
                self.open_track_capture(track_id, &source, channels, monitor)
            });
            self.input_probes.insert(track_id, InputProbe {
                source_id: source.id.clone(),
                channels,
                rate: self.sample_rate,
                input,
                attempted_at: Instant::now(),
            });
        }
    }

    /// Arm or disarm a track. Arming an audio track means you hear its input
    /// through its channel right away: the monitor node is already in the
    /// graph, so this is a gain ramp, with no restart of playback.
    fn toggle_arm(&mut self, track_id: u64) {
        if self.view == View::Arrangement
            && self.project.tracks.iter().any(|track| track.id == track_id && track.frozen.is_some())
        {
            self.error = Some("unfreeze the track before arming it in arrangement".into());
            return;
        }
        if self.settings.calibration_job.is_some() {
            self.error = Some("finish the latency measurement before recording".into());
            return;
        }
        if let Some(lost) = &self.audio_health.lost_device {
            self.error = Some(format!("waiting for playback output {} before recording", lost.label));
            return;
        }
        let changes_tapped_monitor = self.project.tracks.iter().any(|track| {
            matches!(track.input_tap, Some(AudioInputTap::Track { track_id: source, .. }) if source == track_id)
        });
        if changes_tapped_monitor && self.recorder.is_some() {
            self.status = "stop the take before changing its source monitoring".into();
            return;
        }
        toggle_track_arm(&mut self.project.tracks, track_id);
        self.dirty = true;
        self.volume_changed(track_id);
        if changes_tapped_monitor {
            self.restart_for_edit();
        }
        self.ensure_input_monitoring();
    }

    /// Apply the no-arm shortcut's automatic arm only after capture,
    /// transport and the recorder have actually started. Failed starts never
    /// touch armed/dirty state or ramp a live input monitor.
    fn arm_track_after_recording_start(&mut self, track_id: u64) {
        let Some(track) = self.project.track_mut(track_id) else {
            return;
        };
        if track.armed {
            return;
        }
        track.armed = true;
        self.dirty = true;
        self.volume_changed(track_id);
        self.ensure_input_monitoring();
    }

    fn any_audio_armed(&self) -> bool {
        self.project
            .tracks
            .iter()
            .any(|track| track.kind == TrackKind::Audio && track.armed)
    }

    /// With the transport stopped, keep an output stream running so armed
    /// inputs are audible. Playback already renders the monitor nodes.
    fn ensure_input_monitoring(&mut self) {
        if self.settings.calibration_job.is_some() {
            return;
        }
        if self.playing || !self.any_audio_armed() {
            return;
        }
        if let Some(driver) = self.driver.as_mut() {
            let _ = driver
                .controller()
                .immediate(EngineCommand::SetMonitoring(true));
            return;
        }
        self.start_monitor_driver();
    }

    fn prepare_track_take(
        &self, path: PathBuf, track_id: u64, tap: AudioInputTap,
        timing: Option<RecordingPlan>,
    ) -> Result<(ActiveRecording, TrackCapture), String> {
        let master = tap == AudioInputTap::Master;
        let node = if master { MASTER_ID } else { Self::tap_input_node(track_id)? };
        let (mut capture, consumer, status) = TrackCapture::new(node, master, self.sample_rate as usize * 2);
        if let Some(plan) = timing {
            capture.set_range(plan.start, plan.end);
            if let Some((start, end)) = plan.loop_pass { capture.set_loop(start, end); }
        }
        let preview = Arc::new(CapturePreview::new());
        let passes = match timing.and_then(|plan| plan.loop_pass) {
            Some((start, end)) => {
                let held = self
                    .project
                    .tracks
                    .iter()
                    .find(|track| track.id == track_id)
                    .map_or(0, |track| track.take_lanes.len());
                let remaining =
                    daw_core::session::MAX_TAKE_LANES_PER_TRACK.saturating_sub(held);
                if remaining == 0 {
                    return Err(format!(
                        "this track already holds {held} take lanes (limit {}). remove a take lane before loop recording.",
                        daw_core::session::MAX_TAKE_LANES_PER_TRACK
                    ));
                }
                Some(LoopPasses::with_limit(end - start, path.clone(), remaining))
            }
            None => None,
        };
        let writer_status = Arc::clone(&status);
        let worker = spawn_wav_writer_until(
            partial_path(&path), consumer, move || writer_status.producer_stopped(),
            self.sample_rate, 2, Arc::clone(&preview), None, passes.clone(),
        )?;
        let recording = ActiveRecording {
            input_stream: None, tap: Some(status), timing, stop: Arc::new(AtomicBool::new(false)),
            #[cfg(feature = "native-pipewire")]
            native: None,
            worker: Some(worker), dropped: Arc::new(AtomicU64::new(0)),
            path, track_id, start_frame: self.playhead_frame, arm_frame: 0,
            armed_ns: 0, clock: Arc::new(CaptureClock { sample_rate: self.sample_rate, ..CaptureClock::default() }), output_delay_frames: 0, calibration: None,
            preview, alignment: RecordingAlignment::default(), progress_frames: 0,
            progress_at: Instant::now(), passes,
        };
        Ok((recording, capture))
    }

    fn start_track_take(&mut self, track_id: u64, tap: AudioInputTap) {
        if !self.recording_output_clock_available() {
            return;
        }
        if !self.arrangement_tracks_unfrozen([track_id]) {
            return;
        }
        let Some(label) = input_tap_label(tap, &input_tap_sources(&self.project)) else {
            self.error = Some("the selected source track is unavailable".into());
            return;
        };
        let started_transport = !self.playing;
        self.prepare_recording_rate();
        let timing = self.audio_recording_plan();
        let path = match next_take_path(track_id) {
            Ok(path) => path,
            Err(error) => { self.error = Some(error); return; }
        };
        let (recording, capture) = match self.prepare_track_take(path.clone(), track_id, tap, timing) {
            Ok(parts) => parts,
            Err(error) => { self.error = Some(error); return; }
        };
        self.view = View::Arrangement;
        let started = if let Some(plan) = timing {
            self.playhead_frame = plan.play_from;
            self.start_playback_with_capture(true, Some(capture), Some((plan, None)));
            self.playing
        } else if started_transport {
            self.start_playback_with_capture(true, Some(capture), None);
            self.playing
        } else {
            self.driver.as_mut().is_some_and(|driver| driver.controller().start_track_capture(capture).is_ok())
        };
        if started {
            self.recorder = Some(recording);
            self.status = format!("recording → {label} (click rec or stop to finish)");
            self.error = None;
        } else {
            drop(recording);
            let _ = fs::remove_file(partial_path(&path));
            if self.error.is_none() {
                self.error = Some("cannot start the engine track capture".into());
            }
        }
    }

    fn start_recording(&mut self) {
        self.start_audio_take(None);
    }

    /// Resolve every armed ordinary audio track into one frozen route plan.
    /// Targets on different interfaces are refused before any stream opens.
    fn plan_capture_targets(
        &self,
        track_ids: &[u64],
    ) -> Result<Vec<CaptureTargetPlan>, String> {
        if track_ids.len() < 2 {
            return Err("a shared capture plan needs at least two armed tracks".into());
        }
        let mut plans = Vec::with_capacity(track_ids.len());
        for &track_id in track_ids {
            let Some(track) = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id && track.kind == TrackKind::Audio)
            else {
                return Err(format!("armed track {track_id} is no longer an audio track"));
            };
            if track.input_tap.is_some() {
                return Err(format!(
                    "'{}' uses an input tap; input taps and live audio inputs cannot record in one pass. disarm one or record separately.",
                    track.name
                ));
            }
            let (source, channels) = self
                .track_capture_settings(Some(track_id))
                .map_err(|error| format!("{}: {error}", track.name))?;
            plans.push(CaptureTargetPlan {
                track_id,
                source: source.clone(),
                channels,
            });
        }
        let first = &plans[0].source;
        if plans.iter().any(|plan| plan.source.id != first.id) {
            let mut labels: Vec<&str> = Vec::new();
            for plan in &plans {
                let label = plan.source.label.as_str();
                if !labels.contains(&label) {
                    labels.push(label);
                }
            }
            return Err(format!(
                "armed tracks use different inputs ({}). choose inputs on one interface, then record again.",
                labels.join(", ")
            ));
        }
        Ok(plans)
    }

    /// Record every armed audio track from one shared multichannel stream.
    /// One start barrier and one transport origin cover all lanes.
    fn start_multi_audio_take(&mut self, track_ids: Vec<u64>) {
        self.start_multi_audio_take_with_plan(track_ids, None);
    }

    fn playback_output_missing_for_recording(&self) -> bool {
        if self.pending_driver_handover.is_some() {
            return true;
        }
        if !(self.playing && self.driver.is_none()) {
            return false;
        }
        // Production recording always requires an active playback driver while
        // logical playback is running. Only unit fixtures that explicitly
        // model a synthetic transport may bypass the output clock.
        #[cfg(test)]
        if TEST_TRANSPORT_ENABLED.with(|enabled| enabled.get()) {
            return false;
        }
        true
    }

    /// Ordinary recording needs an active output transport clock. During a
    /// deferred full restart `playing` stays true while the output is absent,
    /// and during a checked handover the old driver is already stopping.
    fn recording_output_clock_available(&mut self) -> bool {
        if self.pending_driver_handover.is_some() {
            self.error = Some("waiting for audio output handover before recording.".into());
            self.status = "recording not started".into();
            return false;
        }
        if self.playback_output_missing_for_recording() {
            self.error = Some("waiting for audio output to reopen before recording.".into());
            self.status = "recording not started".into();
            return false;
        }
        true
    }

    fn start_multi_audio_take_with_plan(
        &mut self,
        track_ids: Vec<u64>,
        plan_override: Option<RecordingPlan>,
    ) {
        if track_ids.len() < 2 {
            return;
        }
        if !self.recording_output_clock_available() {
            return;
        }
        if !self.arrangement_tracks_unfrozen(track_ids.iter().copied()) {
            return;
        }
        if self.clip_count() + track_ids.len() > MAX_CLIPS {
            let needed = self.clip_count() + track_ids.len() - MAX_CLIPS;
            self.error = Some(format!(
                "free {needed} arrangement clip slot{} before recording (limit {MAX_CLIPS})",
                if needed == 1 { "" } else { "s" }
            ));
            return;
        }
        #[cfg(feature = "native-pipewire")]
        if self.backend == Backend::PipeWire {
            self.error = Some(
                "PipeWire native capture records one armed track at a time. disarm all but one track and record again."
                    .into(),
            );
            return;
        }
        self.capture_devices_now();
        let plans = match self.plan_capture_targets(&track_ids) {
            Ok(plans) => plans,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        let source = plans[0].source.clone();
        if source.id.host() == cpal::HostId::Jack && self.audio_health.missing_jack_capture.is_some() {
            self.error = Some("waiting for the selected jack capture ports to return".into());
            return;
        }
        if plan_override
            .or_else(|| self.audio_recording_plan())
            .and_then(|plan| plan.loop_pass)
            .is_some()
        {
            self.error = Some(
                "loop recording captures one armed track at a time. turn the loop off or disarm all but one track."
                    .into(),
            );
            return;
        }
        let mut paths = Vec::with_capacity(plans.len());
        for plan in &plans {
            match next_take_path(plan.track_id) {
                Ok(path) => paths.push(path),
                Err(error) => {
                    self.error = Some(error);
                    return;
                }
            }
        }
        self.view = View::Arrangement;
        let started_transport = !self.playing;
        let rate_before = self.sample_rate;
        self.prepare_recording_rate();
        if plan_override.is_some() && self.sample_rate != rate_before {
            self.error = Some(
                "queued recording canceled: the audio sample rate changed before capture opened."
                    .into(),
            );
            self.status = "queued recording canceled".into();
            return;
        }
        let stopped_cursor = self.recording_cursor_on_saved_map(self.playhead_frame);
        let mut timing = plan_override.or_else(|| self.audio_recording_plan());
        if timing.and_then(|plan| plan.loop_pass).is_some() {
            self.error = Some(
                "loop recording captures one armed track at a time. turn the loop off or disarm all but one track."
                    .into(),
            );
            return;
        }
        if timing.is_none() && started_transport {
            timing = Some(RecordingPlan {
                play_from: stopped_cursor,
                start: stopped_cursor,
                end: None,
                count_in: None,
                loop_pass: None,
                session_ticket: 0,
            });
        }
        // Preserve saved JACK peer mappings before retiring the per-track
        // probes. All armed routes must describe one shared channel mapping;
        // silently opening fresh default connections is never acceptable.
        let mut restore_routes: Vec<(u64, daw_engine::driver::JackRoute)> = Vec::new();
        if source.id.host() == cpal::HostId::Jack {
            for plan in &plans {
                let route = self
                    .audio_health
                    .jack_capture_to_restore
                    .get(&plan.track_id)
                    .cloned()
                    .or_else(|| {
                        self.input_probes
                            .get(&plan.track_id)
                            .and_then(|probe| probe.input.as_ref().ok())
                            .and_then(|input| input.stream.jack_route())
                    });
                if let Some(route) = route {
                    // Keep the mapping owned by the track before probes are
                    // retired; failed startup and ordinary Stop must preserve it.
                    self.remember_jack_capture_route([plan.track_id], &route);
                    restore_routes.push((plan.track_id, route));
                }
            }
            let mappings = restore_routes
                .iter()
                .map(|(track_id, route)| (*track_id, route.peer_channels()))
                .collect::<Vec<_>>();
            if let Err(error) = validate_shared_jack_routes(&mappings) {
                self.error = Some(error);
                return;
            }
        }
        let primary_route = restore_routes.first().map(|(_, route)| route.clone());
        // Retire probes on this clock before opening the one shared stream so
        // an exclusive ALSA/JACK probe cannot contend with the take.
        self.input_probes.retain(|_, probe| probe.source_id != source.id);
        let open_started = Instant::now();
        let mut configs = Vec::with_capacity(plans.len());
        for plan in &plans {
            let monitor = Arc::clone(
                self.track_monitors
                    .entry(plan.track_id)
                    .or_insert_with(|| Arc::new(RecordingMonitor::new())),
            );
            configs.push((plan.track_id, plan.channels, monitor));
        }
        // Prepare input and every writer before releasing playback, so slow
        // device opening cannot consume the opening attack or start/pause a
        // transport after a failed preflight.
        let input = match FanoutCaptureInput::open(
            &source,
            configs,
            self.sample_rate,
            self.buffer_frames,
        ) {
            Ok(input) => input,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        if let Err(error) = input.restore_jack_route(primary_route.as_ref()) {
            self.error = Some(format!(
                "could not restore the saved JACK capture route for shared recording: {error}"
            ));
            return;
        }
        let mut input = input;
        if let Err(error) = input.wait_ready() {
            self.error = Some(error);
            return;
        }
        if let Some(route) = input.jack_route() {
            // Retain the acquired/restored mapping for every lane across this
            // take's Stop and any queued or subsequent take.
            self.remember_jack_capture_route(plans.iter().map(|plan| plan.track_id), &route);
        }
        let prepared = match input.prepare_takes(&paths, self.sample_rate) {
            Ok(prepared) => prepared,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        if let Some(plan) = timing {
            if !self.start_timed_recording_playback(
                plan,
                &prepared.clock,
                &source,
                plans[0].channels,
                plans.iter().map(|plan| plan.channels).collect(),
            ) {
                prepared.abort();
                if self.error.is_none() {
                    self.error = Some("cannot start the transport for audio recording".into());
                }
                return;
            }
        } else if started_transport
            && !self.start_recording_transport()
        {
            prepared.abort();
            if self.error.is_none() {
                self.error = Some("cannot start the transport for audio recording".into());
            }
            return;
        }
        let arm_frame = if let Some(plan) = timing {
            // Timed plans place the take from their explicit project start.
            plan.play_from
        } else if started_transport {
            stopped_cursor
        } else {
            self.midi_transport_frame()
        };
        let armed_ns = if timing.is_none() {
            arm_capture(&prepared.clock)
        } else {
            0
        };
        let output_delay_frames = self.driver.as_ref().map_or(0, |driver| {
            let micros = driver
                .telemetry()
                .predicted_playback_delay_us
                .load(Ordering::Relaxed);
            ns_to_frames(micros.saturating_mul(1_000), self.sample_rate)
        });
        let calibrations = plans
            .iter()
            .map(|plan| {
                self.driver
                    .as_ref()
                    .filter(|_| timing.is_none())
                    .and_then(|driver| {
                        Some(CalibratedTake {
                            clock: driver.telemetry().live_clock().filter(|clock| clock.playing)?,
                            offset: self.input_offset(&source, plan.channels, driver)?,
                        })
                    })
            })
            .collect::<Vec<_>>();
        let input_name = source.label.clone();
        let saved_input_id = source.saved_id().into_owned();
        let resolved_routes = plans
            .iter()
            .map(|plan| ResolvedInputRoute {
                track_id: plan.track_id,
                input: Some(input_name.clone()),
                input_id: Some(saved_input_id.clone()),
                channels: plan.channels.legacy(),
            })
            .collect::<Vec<_>>();
        let PreparedGroupCapture {
            stream,
            stop,
            clock,
            mut lanes,
        } = prepared;
        let primary_lane = lanes.remove(0);
        let mut calibrations = calibrations.into_iter();
        let primary_calibration = calibrations.next().flatten();
        let alignment = RecordingAlignment {
            open_ms: open_started.elapsed().as_millis() as u64,
            first_buffer_frames: 0,
            output_delay_frames,
            arm_frame,
        };
        let provisional_start = timing.map_or_else(
            || aligned_start_frame(arm_frame, 0, output_delay_frames),
            |plan_timing| plan_timing.start,
        );
        let mut lane_peaks = vec![(primary_lane.track_id, Arc::clone(&primary_lane.peak))];
        let mut secondary = Vec::with_capacity(lanes.len());
        for (lane, calibration) in lanes.into_iter().zip(calibrations) {
            lane_peaks.push((lane.track_id, Arc::clone(&lane.peak)));
            secondary.push(SecondaryTake {
                path: lane.path,
                track_id: lane.track_id,
                worker: Some(lane.worker),
                dropped: lane.dropped,
                calibration,
                output_delay_frames,
                arm_frame,
            });
        }
        let primary_preview = primary_lane.preview;
        primary_preview.set_secondary(secondary);
        primary_preview.set_lane_peaks(lane_peaks);
        primary_preview.set_routes(resolved_routes);
        let track_count = plans.len();
        self.recorder = Some(ActiveRecording {
            input_stream: stream,
            tap: None,
            timing,
            stop,
            #[cfg(feature = "native-pipewire")]
            native: None,
            worker: Some(primary_lane.worker),
            dropped: primary_lane.dropped,
            path: primary_lane.path,
            track_id: primary_lane.track_id,
            start_frame: provisional_start,
            arm_frame,
            armed_ns,
            clock,
            output_delay_frames,
            calibration: primary_calibration,
            preview: primary_preview,
            alignment,
            progress_frames: 0,
            progress_at: Instant::now(),
            passes: None,
        });
        self.status = format!(
            "recording → {track_count} tracks on {input_name} (click rec or stop to finish)"
        );
        self.error = None;
        eprintln!(
            "Rusty multi-track recording start: input={input_name}; tracks={track_ids:?}; rate={}Hz; open_ms={}; arm_frame={}; predicted_output_delay_ms={:.2}",
            self.sample_rate,
            alignment.open_ms,
            alignment.arm_frame,
            alignment.output_delay_ms(self.sample_rate),
        );
    }

    fn start_audio_take(&mut self, slot: Option<SessionRecordTarget>) {
        self.start_audio_take_for(slot, None, None);
    }

    fn start_audio_take_for(
        &mut self,
        slot: Option<SessionRecordTarget>,
        explicit_target: Option<u64>,
        plan_override: Option<RecordingPlan>,
    ) {
        if self.recorder.is_some() { return; }
        if !self.recording_output_clock_available() {
            return;
        }
        if self.pending_queued_resume.take().is_some() {
            self.recording_context_generation =
                self.recording_context_generation.wrapping_add(1);
            self.status = "queued recording canceled".into();
        }
        if self.settings.calibration_job.is_some() {
            self.error = Some("finish the latency measurement before recording".into());
            return;
        }
        if slot.is_none() && self.clip_count() >= MAX_CLIPS {
            self.error = Some(format!("free an arrangement clip slot before recording (limit {MAX_CLIPS})"));
            return;
        }
        let armed_audio = if slot.is_none() {
            armed_audio_track_ids(&self.project)
        } else {
            Vec::new()
        };
        if slot.is_none() && explicit_target.is_none() && armed_audio.len() > 1 {
            self.start_multi_audio_take_with_plan(armed_audio, plan_override);
            return;
        }
        let selected = if let Some(target) = explicit_target {
            Some(target)
        } else if slot.is_none() && armed_audio.len() == 1 {
            Some(armed_audio[0])
        } else {
            slot.map(|target| target.track).or(self.selected_track)
        };
        if let Some(track) = self.project.tracks.iter().find(|track| Some(track.id) == selected)
            && let Some(tap) = track.input_tap
        {
            if let Some(slot) = slot {
                self.start_session_track_take(slot, tap);
            } else {
                self.start_track_take(track.id, tap);
            }
            return;
        }
        let target = selected.filter(|&id| self.project.tracks.iter()
            .any(|track| track.id == id && track.kind == TrackKind::Audio));
        if slot.is_none() && !self.arrangement_tracks_unfrozen(target) {
            return;
        }
        #[cfg(feature = "native-pipewire")]
        if self.backend == Backend::PipeWire {
            if self.current_audio_driver().is_none() {
                self.start_monitor_driver();
            }
            if self.current_audio_driver().and_then(AudioDriver::pipewire_capture).is_some() {
                if let Err(error) = self.start_pipewire_take(target) { self.error = Some(error); }
                return;
            }
        }
        self.capture_devices_now();
        let (source, channels) = match self.track_capture_settings(selected) {
            Ok((source, channels)) => (source.clone(), channels),
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        if source.id.host() == cpal::HostId::Jack && self.audio_health.missing_jack_capture.is_some() {
            self.error = Some("waiting for the selected jack capture ports to return".into());
            return;
        }
        let input_name = &source.label;
        let track_id = target.unwrap_or(self.next_id);
        if target.is_none() && self.project.tracks.len() >= MAX_TRACKS {
            self.error = Some("maximum 48 tracks and groups".into());
            return;
        }
        let path = match next_take_path(track_id) {
            Ok(path) => path,
            Err(error) => { self.error = Some(error); return; }
        };
        if slot.is_none() {
            // Retire competing probes on the same exclusive input before the
            // armed target opens or reuses its stream.
            self.input_probes
                .retain(|id, probe| *id == track_id || probe.source_id != source.id);
        }
        if let Err(error) = self.check_capture_owner(&source, track_id) {
            self.error = Some(error);
            return;
        }
        let input = self.input_probes.remove(&track_id)
            .filter(|probe| probe.matches(&source, channels, self.sample_rate));
        let probe_rate = input.as_ref().map(|probe| probe.rate);
        let input = input.and_then(|probe| probe.input.ok());
        if let Some(route) = input
            .as_ref()
            .and_then(|input| input.stream.jack_route())
        {
            self.remember_jack_capture_route([track_id], &route);
        }
        // The take uses the same pinned stream that feeds the track's monitor
        // ring, so an armed track keeps being heard while it records.
        let monitor = Arc::clone(
            self.track_monitors
                .entry(track_id)
                .or_insert_with(|| Arc::new(RecordingMonitor::new())),
        );
        if slot.is_none() {
            self.view = View::Arrangement;
        }
        let started_transport = !self.playing;
        let rate_before = self.sample_rate;
        self.prepare_recording_rate();
        if plan_override.is_some() && self.sample_rate != rate_before {
            self.error = Some(
                "queued recording canceled: the audio sample rate changed before capture opened."
                    .into(),
            );
            self.status = "queued recording canceled".into();
            return;
        }
        let mut timing = if slot.is_none() {
            plan_override.or_else(|| self.audio_recording_plan())
        } else {
            None
        };
        let stopped_cursor = self.recording_cursor_on_saved_map(self.playhead_frame);
        if slot.is_none() && started_transport && timing.is_none() {
            timing = Some(RecordingPlan {
                play_from: stopped_cursor,
                start: stopped_cursor,
                end: None,
                count_in: None,
                loop_pass: None,
                session_ticket: 0,
            });
        }
        let open_started = Instant::now();
        let passes = match timing.and_then(|plan| plan.loop_pass) {
            Some((start, end)) => {
                let held = self
                    .project
                    .tracks
                    .iter()
                    .find(|track| track.id == track_id)
                    .map_or(0, |track| track.take_lanes.len());
                let remaining =
                    daw_core::session::MAX_TAKE_LANES_PER_TRACK.saturating_sub(held);
                if remaining == 0 {
                    self.error = Some(format!(
                        "this track already holds {held} take lanes (limit {}). remove a take lane before loop recording.",
                        daw_core::session::MAX_TAKE_LANES_PER_TRACK
                    ));
                    self.status = "recording not started".into();
                    return;
                }
                Some(LoopPasses::with_limit(end - start, path.clone(), remaining))
            }
            None => None,
        };
        let input = input.filter(|_| probe_rate == Some(self.sample_rate))
            .map_or_else(|| self.open_track_capture(track_id, &source, channels, Arc::clone(&monitor)), Ok);
        let writer_passes = passes.clone();
        let recording = input.and_then(|mut input| {
            input.wait_ready()?;
            input.prepare_take(&path, self.sample_rate, channels, writer_passes)
        });
        match recording {
            Ok(parts) => {
                let added_track = target.is_none();
                let added_snapshot = added_track.then(|| AddedTrackRollback {
                    next_id: self.next_id,
                    selected_track: self.selected_track,
                    selected_clip: self.selected_clip,
                    dirty: self.dirty,
                    status: self.status.clone(),
                    track_count: self.project.tracks.len(),
                });
                if added_track {
                    self.add_audio_track();
                    if self.selected_track != Some(track_id) {
                        if let Some(snapshot) = &added_snapshot {
                            self.rollback_added_audio_track(snapshot, track_id);
                        }
                        abort_capture_session(parts, &path);
                        if self.error.is_none() {
                            self.error = Some("cannot add an audio track for the take".into());
                        }
                        return;
                    }
                }
                if let Some(target) = slot {
                    let plan = self.session_record_plan(target);
                    let input = TimedHardwareInput {
                        clock: &parts.clock,
                        source: &source,
                        channels,
                        channel_maps: vec![channels],
                        gate_offset: std::sync::OnceLock::new(),
                    };
                    if !self.begin_session_take(plan, None, Some(input)) {
                        if let Some(snapshot) = &added_snapshot {
                            self.rollback_added_audio_track(snapshot, track_id);
                        }
                        abort_capture_session(parts, &path);
                        return;
                    }
                    self.session_record_target = slot;
                    timing = Some(plan);
                } else if let Some(plan) = timing {
                    if !self.start_timed_recording_playback(
                        plan,
                        &parts.clock,
                        &source,
                        channels,
                        vec![channels],
                    ) {
                        if let Some(snapshot) = &added_snapshot {
                            self.rollback_added_audio_track(snapshot, track_id);
                        }
                        abort_capture_session(parts, &path);
                        if self.error.is_none() {
                            self.error = Some("cannot start the transport for audio recording".into());
                        }
                        return;
                    }
                } else if started_transport {
                    // Capture and its writer are ready before playback is
                    // released, so slow input opening cannot eat the attack.
                    if !self.start_recording_transport() {
                        if let Some(snapshot) = &added_snapshot {
                            self.rollback_added_audio_track(snapshot, track_id);
                        }
                        abort_capture_session(parts, &path);
                        if self.error.is_none() {
                            self.error = Some("cannot start the transport for audio recording".into());
                        }
                        return;
                    }
                }
                let resolved_routes = if slot.is_none() {
                    vec![ResolvedInputRoute {
                        track_id,
                        input: Some(input_name.clone()),
                        input_id: Some(source.saved_id().into_owned()),
                        channels: channels.legacy(),
                    }]
                } else {
                    Vec::new()
                };
                parts.preview.set_routes(resolved_routes);
                let arm_frame = if let Some(plan) = timing {
                    plan.play_from
                } else if started_transport {
                    stopped_cursor
                } else {
                    self.midi_transport_frame()
                };
                let armed_ns = if timing.is_none() { arm_capture(&parts.clock) } else { 0 };
                let output_delay_frames = self.driver.as_ref().map_or(0, |driver| {
                    let micros = driver
                        .telemetry()
                        .predicted_playback_delay_us
                        .load(Ordering::Relaxed);
                    ns_to_frames(micros.saturating_mul(1_000), self.sample_rate)
                });
                let calibration = self.driver.as_ref().filter(|_| timing.is_none()).and_then(|driver| {
                    Some(CalibratedTake {
                        clock: driver.telemetry().live_clock().filter(|clock| clock.playing)?,
                        offset: self.input_offset(&source, channels, driver)?,
                    })
                });
                // Provisional start; the true first-buffer offset is resolved
                // when the callback delivers its first accepted buffer.
                let start_frame = timing.map_or_else(|| aligned_start_frame(arm_frame, 0, output_delay_frames), |plan| plan.start);
                let alignment = RecordingAlignment {
                    open_ms: open_started.elapsed().as_millis() as u64,
                    first_buffer_frames: 0,
                    output_delay_frames,
                    arm_frame,
                };
                self.recorder = Some(ActiveRecording {
                    input_stream: Some(parts.stream), tap: None, timing, stop: parts.stopped,
                    #[cfg(feature = "native-pipewire")]
                    native: None,
                    worker: Some(parts.writer), dropped: parts.dropped,
                    path: path.clone(), track_id, start_frame, arm_frame,
                    armed_ns,
                    clock: parts.clock,
                    output_delay_frames,
                    calibration,
                    preview: parts.preview, alignment,
                    progress_frames: 0, progress_at: std::time::Instant::now(),
                    passes,
                });
                self.status = format!("recording → {input_name} (click rec or stop to finish)");
                self.error = None;
                // The output-delay estimate comes from the
                // output stream's reported delay, never an acoustic loopback.
                eprintln!(
                    "Rusty recording start: input={input_name}; rate={}Hz; open_ms={}; arm_frame={}; predicted_output_delay_ms={:.2}; provisional_clip_start_frame={}",
                    self.sample_rate,
                    alignment.open_ms,
                    alignment.arm_frame,
                    alignment.output_delay_ms(self.sample_rate),
                    start_frame,
                );
            }
            Err(error) => {
                self.error = Some(error);
            }
        }
    }

    #[cfg(feature = "native-pipewire")]
    fn pipewire_take_target(&self, resolved_target: Option<u64>) -> Option<u64> {
        resolved_target.filter(|id| {
            self.project
                .tracks
                .iter()
                .any(|track| track.id == *id && track.kind == TrackKind::Audio)
        })
    }

    #[cfg(feature = "native-pipewire")]
    fn start_pipewire_take(&mut self, resolved_target: Option<u64>) -> Result<(), String> {
        use daw_engine::driver_pipewire::{PipeWireCapture, PipeWireTakeSample};
        let capture = Arc::clone(&self.pipewire.capture);
        let Some(mut reader) = capture.arm() else {
            return Err("The native stereo input has no capture buffers".into());
        };
        let prior_clock = self.current_audio_driver().map(|driver| Arc::clone(driver.telemetry()));
        let resolved_target = self.pipewire_take_target(resolved_target);
        let target = resolved_target.and_then(|id| self.project.tracks.iter()
            .find(|track| track.id == id && track.kind == TrackKind::Audio));
        let channels = match target {
            Some(track) => pipewire_track_channels(&self.pipewire, track)
                .ok_or("The track selects a different input from the native stereo endpoint")?,
            None => RecordInputChannels::Stereo,
        };
        let track_id = target.map_or(self.next_id, |track| track.id);
        let path = next_take_path(track_id)?;
        if target.is_none() {
            self.add_audio_track();
            if self.selected_track != Some(track_id) { return Err("Cannot add a track for the take".into()); }
        }
        self.view = View::Arrangement;
        let started_transport = !self.playing;
        self.prepare_recording_rate();
        let timing = self.recording_plan();
        if let Some(plan) = timing {
            let previous = self.playhead_frame;
            self.playhead_frame = plan.play_from;
            self.start_playback_with_capture(true, None, Some((plan, None)));
            if !self.playing {
                self.playhead_frame = previous;
                return Err("Cannot start the transport for audio recording".into());
            }
        } else if started_transport {
            self.start_playback();
            if !self.playing { return Err("Cannot start the transport for audio recording".into()); }
            self.wait_for_engine_transport();
        }
        let telemetry = self.driver.as_ref().map(|driver| Arc::clone(driver.telemetry()))
            .ok_or("The audio driver stopped")?;
        if !prior_clock.is_some_and(|prior| Arc::ptr_eq(&prior, &telemetry)) {
            let Some(reopened) = capture.arm() else {
                if started_transport { self.pause_playback(); }
                return Err("The native stereo input stopped delivering buffers".into());
            };
            reader = reopened;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let native = Arc::new(NativeTakeStatus {
            first_project_frame: AtomicU64::new(u64::MAX), interrupted: AtomicBool::new(false),
        });
        let writer_status = Arc::clone(&native);
        let writer_stop = Arc::clone(&native);
        let clock = Arc::new(CaptureClock { sample_rate: self.sample_rate, ..CaptureClock::default() });
        let worker_clock = Arc::clone(&clock);
        let writer_clock = Arc::clone(&clock);
        let preview = Arc::new(CapturePreview::new());
        let arm_frame = self.midi_transport_frame();
        let armed_ns = arm_capture(&clock);
        let mut range_pending = timing;
        let worker = spawn_wav_writer_from(
            partial_path(&path),
            move |stopping| {
                if let Some(plan) = range_pending {
                    let start = telemetry.recording_start.load(Ordering::Acquire).checked_sub(1)?;
                    reader.set_range(start, plan.start, plan.end);
                    range_pending = None;
                }
                match reader.read(stopping) {
                PipeWireTakeSample::Interrupted => {
                    writer_status.interrupted.store(true, Ordering::Release);
                    None
                }
                PipeWireTakeSample::Complete => {
                    worker_clock.timed_finished.store(true, Ordering::Release);
                    None
                }
                PipeWireTakeSample::Pending => None,
                PipeWireTakeSample::Frame(frame) => {
                    if let Some(first) = reader.first_project_frame() {
                        writer_status.first_project_frame.store(first, Ordering::Release);
                    }
                    let frame = PipeWireCapture::select_channels(frame, channels);
                    worker_clock.record_native_drained_frame();
                    worker_clock.meter_peak.store(frame.left.abs().max(frame.right.abs()).to_bits(), Ordering::Relaxed);
                    Some(frame)
                }
                }
            },
            move || stopped.load(Ordering::Acquire) || writer_stop.interrupted.load(Ordering::Acquire)
                || writer_clock.timed_finished.load(Ordering::Acquire),
            self.sample_rate,
            if channels == RecordInputChannels::Stereo { 2 } else { 1 },
            Arc::clone(&preview),
            None,
            None,
        );
        let worker = match worker {
            Ok(worker) => worker,
            Err(error) => {
                if started_transport { self.pause_playback(); }
                return Err(error);
            }
        };
        let label = self.pipewire.input.as_deref().unwrap_or("PipeWire stereo input");
        self.recorder = Some(ActiveRecording {
            input_stream: None, native: Some(native), tap: None, timing, stop, worker: Some(worker),
            dropped: Arc::new(AtomicU64::new(0)),
            path, track_id, start_frame: timing.map_or(arm_frame, |plan| plan.start), arm_frame, armed_ns, clock,
            output_delay_frames: 0, preview, alignment: RecordingAlignment { arm_frame, ..Default::default() },
            progress_frames: 0, progress_at: Instant::now(), calibration: None, passes: None,
        });
        self.status = format!("Recording → {label} (click REC or Stop to finish)");
        self.error = None;
        Ok(())
    }

    /// Release playback on the same engine clock/capture boundary as timed
    /// punch/count-in takes: the engine names the take's start frame and the
    /// input gate maps callback timestamps sample-accurately onto it.
    fn start_timed_recording_playback(
        &mut self,
        plan: RecordingPlan,
        clock: &Arc<CaptureClock>,
        source: &CaptureSource,
        channels: InputChannelMap,
        channel_maps: Vec<InputChannelMap>,
    ) -> bool {
        #[cfg(test)]
        if TEST_TRANSPORT_ENABLED.with(|enabled| enabled.get()) {
            TEST_TRANSPORT_STARTS.with(|count| count.set(count.get().saturating_add(1)));
            test_event("transport");
            arm_capture(clock);
            self.playback_view = self.view;
            self.playhead_frame = plan.play_from;
            self.playing = true;
            return true;
        }
        let previous = self.playhead_frame;
        self.playhead_frame = plan.play_from;
        let timed = TimedHardwareInput {
            clock,
            source,
            channels,
            channel_maps,
            gate_offset: std::sync::OnceLock::new(),
        };
        self.start_playback_with_capture(true, None, Some((plan, Some(timed))));
        if self.playing {
            true
        } else {
            self.playhead_frame = previous;
            false
        }
    }

    fn start_recording_transport(&mut self) -> bool {
        #[cfg(test)]
        if TEST_TRANSPORT_ENABLED.with(|enabled| enabled.get()) {
            TEST_TRANSPORT_STARTS.with(|count| count.set(count.get().saturating_add(1)));
            test_event("transport");
            self.playback_view = self.view;
            self.playing = true;
            return true;
        }
        self.start_playback();
        self.playing
    }

    /// Block (briefly) until the output callback has run at least once after
    /// the commands queued so far, so `midi_transport_frame` reports the new
    /// transport position rather than the stale one from before Play.
    #[cfg(feature = "native-pipewire")]
    fn wait_for_engine_transport(&self) {
        let Some(driver) = self.driver.as_ref() else { return };
        let telemetry = driver.telemetry();
        let queued_at = telemetry.callbacks.load(Ordering::Acquire);
        let deadline = Instant::now() + Duration::from_millis(500);
        // The callback in progress when Play was queued may have drained its
        // inbox already, so wait for one full callback after it.
        while telemetry.callbacks.load(Ordering::Acquire) < queued_at.saturating_add(2)
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_micros(500));
        }
    }

    fn recorder_is_finalizing(&self) -> bool {
        self.recorder
            .as_ref()
            .is_some_and(|recording| recording.preview.is_finalizing())
    }

    fn recorder_has_queued_intent(&self) -> bool {
        self.pending_queued_resume.is_some()
            || self
                .recorder
                .as_ref()
                .is_some_and(|recording| recording.preview.has_queued())
    }

    /// Explicit user seek/Return advances the transport context separately
    /// from natural playback movement and cancels any retained queued take.
    fn note_explicit_transport_change(&mut self) -> bool {
        self.transport_context_revision = self.transport_context_revision.wrapping_add(1);
        self.explicit_restart_destination = None;
        let mut canceled = self.pending_queued_resume.take().is_some();
        if let Some(recording) = self.recorder.as_ref() {
            let mut control = recording.preview.control.lock().unwrap();
            canceled |= control.queued.take().is_some();
        }
        canceled
    }

    /// Visible top-bar Record key state. Active capture advertises Stop;
    /// finalizing capture advertises only queueing the next take, and a
    /// retained intent says it is already queued. The same helper drives the
    /// key rendering and the regression that checks dispatch.
    fn transport_record_control(&self) -> TransportRecordControl {
        if self.midi_take.is_some() {
            TransportRecordControl {
                icon: "■",
                on: true,
                help: "finish and keep the midi take.",
            }
        } else if self.audio_capture_active() {
            TransportRecordControl {
                icon: "■",
                on: true,
                help: "stop and keep the take as a wav clip.",
            }
        } else if self.recorder_is_finalizing() {
            if self.recorder_has_queued_intent() {
                TransportRecordControl {
                    icon: "●",
                    on: true,
                    help: "record queued: the next take starts after this one finishes. press stop or escape to cancel the queued take.",
                }
            } else {
                TransportRecordControl {
                    icon: "●",
                    on: false,
                    help: "queue the next take while the current take finishes.",
                }
            }
        } else if self.pending_queued_resume.is_some() {
            TransportRecordControl {
                icon: "●",
                on: true,
                help: "record queued: waiting for playback media preparation. press stop or escape to cancel the queued take.",
            }
        } else if self.session_performance.is_some() {
            TransportRecordControl {
                icon: "■",
                on: true,
                help: "finish recording the session into arrangement.",
            }
        } else if self.playing && self.playback_view == View::Session {
            TransportRecordControl {
                icon: "●",
                on: false,
                help: "record session launches into arrangement.",
            }
        } else if !self.playing && self.view == View::Session {
            TransportRecordControl {
                icon: "●",
                on: false,
                help: "start arrangement recording, then launch session clips.",
            }
        } else if self.selected_track.is_some_and(|id| {
            self.project
                .tracks
                .iter()
                .any(|track| track.id == id && track.kind == TrackKind::Midi)
        }) {
            TransportRecordControl {
                icon: "●",
                on: false,
                help: "record your midi keyboard. enable ovr to add to an existing clip.",
            }
        } else {
            TransportRecordControl {
                icon: "●",
                on: false,
                help: "record the mic into the selected audio track.",
            }
        }
    }

    /// Why an idle empty-track detail action cannot honor its explicit target.
    fn empty_audio_track_record_block_reason(&self, track_id: u64) -> Option<&'static str> {
        let track = self.project.tracks.iter().find(|track| {
            track.id == track_id && track.kind == TrackKind::Audio
        })?;
        if self.view == View::Session {
            return Some("switch to Arrangement to record this track.");
        }
        if self.playing && self.playback_view == View::Session {
            return Some("stop Session playback before recording this track.");
        }
        if self.midi_take.is_some() {
            return Some("finish the midi take before recording this track.");
        }
        if self.session_performance.is_some() {
            return Some("finish the arrangement recording before recording this track.");
        }
        if self.settings.calibration_job.is_some() {
            return Some("finish the latency measurement before recording this track.");
        }
        if track.frozen.is_some() {
            return Some("unfreeze this track before recording.");
        }
        if !armed_midi_track_ids(&self.project).is_empty() {
            return Some("disarm the armed MIDI track before recording this audio track.");
        }
        let targets: Vec<u64> = self
            .project
            .tracks
            .iter()
            .filter(|candidate| {
                candidate.kind == TrackKind::Audio
                    && (candidate.armed || candidate.id == track_id)
            })
            .map(|candidate| candidate.id)
            .collect();
        if targets.len() > 1 {
            match self.plan_capture_targets(&targets) {
                Ok(_) => None,
                Err(error)
                    if error.contains("recording inputs have not been discovered")
                        || error.contains("cannot query recording inputs") =>
                {
                    None
                }
                Err(error) if error.contains("different inputs") => Some(
                    "armed audio tracks use different inputs. choose inputs on one interface or disarm the other armed tracks before recording this track.",
                ),
                Err(error) if error.contains("input tap") => Some(
                    "an armed track uses an input tap and cannot share this recording. disarm it before recording this track.",
                ),
                Err(_) => Some(
                    "this track cannot join the armed recording. check the armed inputs or disarm incompatible tracks first.",
                ),
            }
        } else {
            None
        }
    }

    /// Empty audio-track detail action. It explicitly includes the displayed
    /// track in the transaction, alongside any compatible armed audio tracks.
    fn record_empty_audio_track_action(&mut self, track_id: u64) {
        if self.recorder.is_some()
            || self.waiting_for_record_start()
            || self.pending_queued_resume.is_some()
        {
            self.toggle_recording();
            return;
        }
        if !self.project.tracks.iter().any(|track| {
            track.id == track_id && track.kind == TrackKind::Audio
        }) {
            self.error = Some("that audio track is no longer available.".into());
            self.status = "recording not started".into();
            return;
        }
        if let Some(reason) = self.empty_audio_track_record_block_reason(track_id) {
            self.error = Some(reason.into());
            self.status = "recording not started".into();
            return;
        }
        let target_was_armed = self
            .project
            .tracks
            .iter()
            .any(|track| track.id == track_id && track.armed);
        let targets: Vec<u64> = self
            .project
            .tracks
            .iter()
            .filter(|track| {
                track.kind == TrackKind::Audio && (track.armed || track.id == track_id)
            })
            .map(|track| track.id)
            .collect();
        if targets.is_empty() {
            self.error = Some("no audio track is available to record.".into());
            self.status = "recording not started".into();
            return;
        }
        if targets.len() > 1 {
            self.start_multi_audio_take(targets);
        } else {
            self.start_audio_take_for(None, Some(track_id), None);
        }
        if self.recorder.is_some() && !target_was_armed {
            self.arm_track_after_recording_start(track_id);
        }
    }

    fn empty_audio_track_record_control(&self, track_id: u64) -> (&'static str, &'static str, bool) {
        if self.audio_capture_active() {
            (
                "■ stop recording and keep take",
                "arm this track and record. click again to stop.",
                true,
            )
        } else if self.recorder_is_finalizing() {
            if self.recorder_has_queued_intent() {
                (
                    "record queued",
                    "a take is queued while the current take finishes. press stop or escape to cancel the queued take.",
                    false,
                )
            } else {
                (
                    "finishing take…",
                    "wait for the saved take to finish; use the top Record key to queue another take.",
                    false,
                )
            }
        } else if self.pending_queued_resume.is_some() {
            (
                "record queued",
                "a take is queued while playback media prepares. press stop or escape to cancel the queued take.",
                false,
            )
        } else if !self.project.tracks.iter().any(|track| {
            track.id == track_id && track.kind == TrackKind::Audio
        }) {
            (
                "arm and record this track",
                "this audio track is no longer available.",
                false,
            )
        } else if let Some(reason) = self.empty_audio_track_record_block_reason(track_id) {
            ("arm and record this track", reason, false)
        } else {
            (
                "arm and record this track",
                "arm this track and record with the armed tracks. click again to stop.",
                true,
            )
        }
    }

    /// Audio capture that still owns the live input stream. Once records are
    /// handed to the background finalizer the take is draining, so explicit
    /// cursor selection and rewind are safe.
    fn audio_capture_active(&self) -> bool {
        self.recorder
            .as_ref()
            .is_some_and(|recording| !recording.preview.is_finalizing())
    }

    fn transport_take_active(&self) -> bool {
        self.audio_capture_active() || self.midi_take.is_some()
    }

    fn can_finalize_recording_async(&self) -> bool {
        let Some(recording) = self.recorder.as_ref() else {
            return false;
        };
        #[cfg(feature = "native-pipewire")]
        let native_allows_async = recording.native.is_none();
        #[cfg(not(feature = "native-pipewire"))]
        let native_allows_async = true;
        native_allows_async
            && self.session_record_target.is_none()
            && recording.passes.is_none()
            && recording.tap.is_none()
    }

    /// Hand a stopped ordinary take to a background finalizer so the UI can
    /// queue one explicit next Record press while files drain.
    fn begin_finalize_recording_async(&mut self) -> bool {
        if !self.can_finalize_recording_async() || self.recorder_is_finalizing() {
            return false;
        }
        self.observe_clock_adoption();
        let saved_route = self
            .recorder
            .as_ref()
            .and_then(|recording| recording.input_stream.as_ref()?.jack_route());
        if let Some(route) = saved_route {
            let lanes = self.recording_lane_track_ids();
            self.remember_jack_capture_route(lanes, &route);
        }
        let Some(recording) = self.recorder.as_mut() else {
            return false;
        };
        // Latch the common endpoint before the finalizer is dispatched; any
        // delayed callback after this point is ignored.
        recording.clock.request_stop();
        let stream = recording.input_stream.take();
        let stop = Arc::clone(&recording.stop);
        let primary = recording.worker.take();
        let secondary_paths = recording.preview.secondary_paths();
        let secondary = recording.preview.take_secondary_workers();
        let generation = recording.clock.generation;
        let clock = Arc::clone(&recording.clock);
        let preview = Arc::clone(&recording.preview);
        let preparation = FinalizerPreparation {
            sample_rate: recording.clock.sample_rate,
            loader: self.media_loader.worker_clone(),
            primary_path: recording.path.clone(),
            secondary_paths,
        };
        let (receiver, handle, recovery) = spawn_group_finalizer(
            generation,
            clock,
            stream,
            stop,
            primary,
            secondary,
            preparation,
        );
        if let Err(error) = preview.begin_finalization(generation, receiver, handle, recovery) {
            self.error = Some(format!("could not start take finalization: {error}"));
            self.status = "recording finalization failed".into();
            return false;
        }
        self.status = "finishing take…".into();
        true
    }

    fn finish_recording(&mut self) {
        self.observe_clock_adoption();
        if self.recorder_is_finalizing() {
            // A second Stop/Pause while the finalizer drains cancels the one
            // queued next-Record intent without joining the writer on the UI
            // thread. Application exit uses wait_for_recording_finalization.
            if let Some(recording) = self.recorder.as_ref() {
                recording.preview.set_queued(None);
            }
            return;
        }
        let can_async = self.can_finalize_recording_async()
            && self
                .recorder
                .as_ref()
                .is_some_and(|recording| recording.input_stream.is_some());
        if can_async {
            // Pause/Stop cancels an older queued next-record intent and hands
            // the completed take to the background finalizer.
            if let Some(recording) = self.recorder.as_ref() {
                recording.preview.set_queued(None);
            }
            if self.begin_finalize_recording_async() {
                return;
            }
        }
        self.finish_recording_sync();
    }

    fn finish_finalizing_recording_sync(&mut self) {
        self.observe_clock_adoption();
        let Some(recording) = self.recorder.take() else {
            return;
        };
        let slot = self.session_record_target.take();
        let _ = recording.preview.take_queued();
        let prior_error = self.error.take();
        match recording.preview.wait_finalization() {
            Ok(group) if group.generation == recording.clock.generation => {
                self.media_loader.merge_worker(group.loader);
                let _ = self.publish_prepared_finalized_group(
                    &recording,
                    group.primary,
                    group.secondary,
                    slot,
                    group.recovery_failure,
                );
            }
            Ok(_) => {
                self.error = Some(
                    "recording finalization result did not match the capture generation".into(),
                );
                self.status = "recording failed; result ignored".into();
            }
            Err(error) => {
                self.error = Some(format!("recording finalizer failed: {error}"));
                self.status = "recording failed; partial take not imported".into();
            }
        }
        if let Some(prior) = prior_error {
            self.error = Some(match self.error.take() {
                Some(error) => format!("{prior} {error}"),
                None => prior,
            });
        }
    }

    fn finish_recording_sync(&mut self) {
        self.observe_clock_adoption();
        if self.recorder_is_finalizing() {
            self.finish_finalizing_recording_sync();
            return;
        }
        let Some(mut recording) = self.recorder.take() else {
            return;
        };
        let slot = self.session_record_target.take();
        self.error = None;
        if let Some(route) = recording
            .input_stream
            .as_ref()
            .and_then(PinnedCaptureStream::jack_route)
        {
            self.remember_jack_capture_route(
                Self::recording_jack_lane_ids(&recording),
                &route,
            );
        }
        recording.clock.request_stop();
        // Drop the capture stream before stopping the workers, guaranteeing
        // no more writes into the queue after the reader drains it.
        recording.clock.begin_teardown();
        recording.input_stream.take();
        recording.clock.latch_end_after_stream_closed();
        if let Some(tap) = &recording.tap {
            tap.stop();
        }
        recording.stop.store(true, Ordering::Release);
        let secondary_workers = recording.preview.take_secondary_workers();
        let result = join_take_worker(recording.worker.take());
        let secondary_results = secondary_workers
            .into_iter()
            .map(join_take_worker)
            .collect::<Vec<_>>();
        #[cfg(feature = "native-pipewire")]
        if recording.native.is_some() {
            recording.clock.finish_native_drain();
        }
        let input_xruns = recording.clock.xruns.load(Ordering::Relaxed);
        if input_xruns != 0 {
            eprintln!("Rusty capture backend XRUNs: {input_xruns}");
        }
        if recording.passes.is_some() {
            self.finish_loop_recording(&recording, result);
            return;
        }
        self.publish_finalized_group(&recording, result, secondary_results, slot);
    }

    /// Wait for any active take/finalization before releasing the project on
    /// clean application exit.
    fn wait_for_recording_finalization(&mut self) {
        if self.recorder.is_none() {
            return;
        }
        self.playing = false;
        if self.recorder_is_finalizing() {
            self.finish_finalizing_recording_sync();
        } else {
            if let Some(recording) = self.recorder.as_ref() {
                recording.preview.set_queued(None);
            }
            self.finish_recording_sync();
        }
    }

    fn restart_after_publication(&mut self, warning: Option<String>) {
        self.clear_publication_failure();
        if self.playing {
            self.publication_refresh_pending = Some(PendingPublicationRefresh {
                warning: warning.clone(),
                preserve_error: None,
                preserve_status: None,
            });
            if self.current_audio_driver().is_some() {
                // Media demotion and streamed-window preparation run off the UI
                // thread; a generation-checked worker result applies the refresh
                // and restores any capture warning after a fallback restart.
                self.schedule_publication_live_rebuild(warning.clone());
            } else if self.deferred_publication_refresh.is_none() {
                self.deferred_publication_refresh =
                    Some(DeferredPublicationRefresh::FullRestart);
            }
        }
        self.merge_publication_warning(warning);
    }

    fn publication_outcome(warning: Option<String>) -> PublicationOutcome {
        match warning {
            Some(warning) => PublicationOutcome::warning(warning),
            None => PublicationOutcome::clean(),
        }
    }

    fn publish_prepared_finalized_group(
        &mut self,
        recording: &ActiveRecording,
        primary: FinalizedLaneOutcome,
        secondary: Vec<FinalizedLaneOutcome>,
        slot: Option<SessionRecordTarget>,
        recovery_failure: bool,
    ) -> PublicationOutcome {
        let recovery_warning = recovery_failure.then(|| {
            "recording finalizer thread could not start; recovery retried and completed. queued restart is disabled; review the saved takes."
                .to_string()
        });
        let mut outcome = if secondary.is_empty() {
            self.publish_prepared_single_take(
                recording,
                primary,
                slot,
                recovery_warning.clone(),
            )
        } else {
            self.publish_prepared_group_take(
                recording,
                primary,
                secondary,
                recovery_warning.clone(),
            )
        };
        if !outcome.committed
            && let Some(warning) = recovery_warning
        {
            self.error = Some(match self.error.take() {
                Some(existing) if existing.contains(&warning) => existing,
                Some(existing) => format!("{existing} {warning}"),
                None => warning,
            });
            outcome = PublicationOutcome::failed();
        }
        outcome
    }

    fn publish_prepared_single_take(
        &mut self,
        recording: &ActiveRecording,
        outcome: FinalizedLaneOutcome,
        slot: Option<SessionRecordTarget>,
        recovery_warning: Option<String>,
    ) -> PublicationOutcome {
        let capture_rate = recording.clock.sample_rate.max(1);
        let dropped = recording.dropped.load(Ordering::Relaxed);
        let fault_metrics = recording.clock.fault_metrics();
        let tapped = recording.tap.as_deref();
        let interrupted = tapped.is_some_and(TrackCaptureStatus::interrupted);
        #[cfg(feature = "native-pipewire")]
        let native_interrupted = recording
            .native
            .as_ref()
            .is_some_and(|take| take.interrupted.load(Ordering::Acquire));
        let label = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == recording.track_id)
            .map_or_else(
                || format!("track {}", recording.track_id),
                |track| format!("'{}'", track.name),
            );
        match outcome {
            FinalizedLaneOutcome::Ready {
                path,
                frames,
                prepared,
            } => {
                // Only validate the committed writer endpoint where the clock
                // owns the authoritative frame count. Tap and native captures
                // use independent capture timing, including interrupted takes.
                let validate_endpoint = recording.tap.is_none()
                    && recording.passes.is_none()
                    && recording.clock.generation != 0;
                #[cfg(feature = "native-pipewire")]
                let validate_endpoint = validate_endpoint && recording.native.is_none();
                if validate_endpoint {
                    let expected_frames = recording.clock.expected_wav_frames();
                    if frames != expected_frames {
                        self.status = format!("wav take saved at {}; not added to the project", path.display());
                        self.error = Some(format!(
                            "recording finalizer integrity check failed: finalized WAV has {frames} frames, but the committed capture endpoint requires {expected_frames} frames. saved take remains at {}.",
                            path.display()
                        ));
                        return PublicationOutcome::failed();
                    }
                }
                let timing = recording.timing;
                let first_capture = recording.clock.first_capture.load(Ordering::Acquire);
                let first_buffer_frames = if first_capture == u64::MAX {
                    0
                } else {
                    ns_to_frames(
                        first_capture.saturating_sub(recording.armed_ns),
                        capture_rate,
                    )
                };
                let calibrated_start = recording
                    .calibration
                    .filter(|_| first_capture != u64::MAX)
                    .map(|calibration| {
                        calibration.start(
                            recording.clock.live_origin_ns.saturating_add(first_capture),
                        )
                    });
                let start_frame = calibrated_start
                    .map(|frame| frame.max(0) as u64)
                    .unwrap_or_else(|| {
                        tapped
                            .and_then(TrackCaptureStatus::first_frame)
                            .unwrap_or_else(|| {
                                timing.map_or_else(
                                    || {
                                        aligned_start_frame(
                                            recording.arm_frame,
                                            first_buffer_frames,
                                            recording.output_delay_frames,
                                        )
                                    },
                                    |plan| plan.start,
                                )
                            })
                    });
                let source_trim =
                    calibrated_start.map_or(0, |frame| frame.min(0).unsigned_abs());
                let origin_frame = calibrated_start.unwrap_or_else(|| {
                    timing.map_or(start_frame as i64, |plan| plan.start as i64)
                });
                let fault_position = fault_metrics
                    .map(|metrics| CaptureFaultPosition::from_lane(metrics, frames, origin_frame));
                let mut warnings = Vec::new();
                if let Some(position) = fault_position {
                    warnings.push(position.message(
                        &label,
                        "kept the contiguous prefix; review the take before using it.",
                    ));
                } else if dropped > 0 {
                    warnings.push(format!(
                        "recording buffer overran: {dropped} frames were lost. the wav was preserved, but later audio may be shifted earlier on the timeline; review the take before using it."
                    ));
                }
                if tapped.is_some_and(TrackCaptureStatus::latency_changed) {
                    warnings.push("track capture stopped because plug-in delay compensation changed. the contiguous portion was saved.".into());
                } else if interrupted {
                    warnings.push("track capture stopped after a transport discontinuity or busy input queue. the contiguous portion was saved.".into());
                }
                #[cfg(feature = "native-pipewire")]
                if native_interrupted {
                    warnings.push("Native capture was interrupted. Rusty saved the contiguous portion of the take.".into());
                }
                if let Some(warning) = recovery_warning {
                    warnings.push(warning);
                }
                if let Some(slot) = slot {
                    let Some(plan) = timing else {
                        self.status = format!("wav take saved at {}", path.display());
                        self.error = Some(
                            "the slot take has no timing plan. import the saved wav to use it."
                                .into(),
                        );
                        return PublicationOutcome::failed();
                    };
                    if start_frame != plan.start {
                        self.status = format!("wav take saved at {}", path.display());
                        self.error = Some(
                            "the track tap missed the slot's start. import the saved wav to use it."
                                .into(),
                        );
                        return PublicationOutcome::failed();
                    }
                    let duration = self.session_take_duration(slot, plan, frames, capture_rate);
                    self.commit_prepared_media(&path, prepared);
                    let inserted = self.insert_session_recording(
                        slot,
                        ClipKind::Audio(AudioClip::new(path.clone())),
                        duration,
                    );
                    if inserted {
                        self.status = if fault_position.is_some() {
                            "recorded common-prefix audio into the slot • capture warning".into()
                        } else {
                            format!("recorded audio into the slot • {dropped} dropped input frames")
                        };
                    } else {
                        self.status = format!("wav take saved at {}", path.display());
                    }
                    let warning = (!warnings.is_empty()).then(|| warnings.join(" "));
                    if let Some(message) = &warning {
                        self.error = Some(if inserted {
                            message.clone()
                        } else {
                            match self.error.take() {
                                Some(existing) => format!("{existing} {message}"),
                                None => message.clone(),
                            }
                        });
                    } else if interrupted || dropped > 0 {
                        self.error = Some(if inserted {
                            "audio capture was interrupted. review the saved take.".into()
                        } else {
                            match self.error.take() {
                                Some(existing) => format!(
                                    "{existing} audio capture was interrupted. review the saved take."
                                ),
                                None => "audio capture was interrupted. review the saved take."
                                    .into(),
                            }
                        });
                    }
                    return if inserted {
                        Self::publication_outcome(warning)
                    } else {
                        PublicationOutcome::failed()
                    };
                }
                if source_trim >= frames {
                    self.error = Some("the corrected take ends before the project starts".into());
                    self.status = format!("wav take saved at {}", path.display());
                    return PublicationOutcome::failed();
                }
                if self.clip_count() >= MAX_CLIPS {
                    self.error = Some(format!(
                        "arrangement clip limit reached. free a slot and import the saved take at {}",
                        path.display()
                    ));
                    self.status = format!("wav take saved • {dropped} dropped input frames");
                    return PublicationOutcome::failed();
                }
                if !self.arrangement_tracks_unfrozen([recording.track_id]) {
                    self.status = format!("wav take saved at {}", path.display());
                    self.error = Some(format!(
                        "the take track is frozen; unfreeze it and import the saved take at {}",
                        path.display()
                    ));
                    return PublicationOutcome::failed();
                }
                if !self
                    .project
                    .tracks
                    .iter()
                    .any(|track| track.id == recording.track_id)
                {
                    self.error = Some(format!(
                        "the take track was removed; saved take at {}",
                        path.display()
                    ));
                    self.status = format!("wav take saved at {}", path.display());
                    return PublicationOutcome::failed();
                }
                let (start_ticks, ticks, placement_offset_ns) =
                    self.tap_take_placement_at_rate(start_frame, frames - source_trim, capture_rate);
                let id = self.take_next_id();
                self.begin_recording_history_pass();
                for route in recording.preview.routes() {
                    if let Some(track) = self.project.track_mut(route.track_id) {
                        track.record_input = route.input;
                        track.record_input_id = route.input_id;
                        if let Some(channels) = route.channels {
                            track.record_input_channels = channels;
                        }
                    }
                }
                self.commit_prepared_media(&path, prepared);
                if let Some(track) = self.project.track_mut(recording.track_id) {
                    let mut audio = AudioClip::new(path.clone());
                    audio.placement_offset_ns = placement_offset_ns;
                    audio.source_offset_frames = source_trim;
                    track.clips.push(Clip {
                        id,
                        start: MusicalTime::from_ticks(start_ticks),
                        duration: MusicalTime::from_ticks(ticks),
                        kind: ClipKind::Audio(audio),
                        scale_override: None,
                        envelopes: Vec::new(),
                        session_capture: None,
                        take_id: None,
                        groove: None,
                        color: None,
                    });
                    self.finish_recording_history_pass();
                    self.selected_track = Some(recording.track_id);
                    self.selected_clip = Some(id);
                    self.detail = Detail::Clip;
                    self.dirty = true;
                    self.status = if fault_position.is_some() {
                        format!(
                            "saved common-prefix wav take ({:.2}s, {} frames) to {} • capture warning",
                            frames as f64 / capture_rate as f64,
                            frames,
                            path.display()
                        )
                    } else {
                        format!(
                            "saved wav take ({:.2}s, {} frames) to {} • {} dropped input frames",
                            frames as f64 / capture_rate as f64,
                            frames,
                            path.display(),
                            dropped
                        )
                    };
                    let warning = (!warnings.is_empty()).then(|| warnings.join(" "));
                    self.error = warning.clone();
                    let padding = recording.clock.timed_first_offset.load(Ordering::Acquire);
                    if padding > 0 {
                        self.status
                            .push_str(&format!(" • {padding} leading frames filled with silence"));
                    }
                    if tapped.is_none() {
                        let first_callback = recording.clock.first_callback.load(Ordering::Relaxed);
                        eprintln!(
                            "Rusty recording finished: frames={frames}; dropped={dropped}; rate={}Hz; start_frame={start_frame}; arm_frame={}; first_capture_after_arm_ms={:.2}; first_callback_after_arm_ms={:.2}; predicted_output_delay_ms={:.2}",
                            capture_rate,
                            recording.arm_frame,
                            recording.alignment.first_buffer_ms(capture_rate),
                            first_callback.saturating_sub(recording.armed_ns) as f64 / 1_000_000.0,
                            recording.alignment.output_delay_ms(capture_rate),
                        );
                    }
                    self.restart_after_publication(warning.clone());
                    return Self::publication_outcome(warning);
                }
                PublicationOutcome::failed()
            }
            FinalizedLaneOutcome::Empty { path } => {
                let detail = if let Some(metrics) = fault_metrics {
                    let origin_frame = recording
                        .timing
                        .map_or(recording.start_frame as i64, |plan| plan.start as i64);
                    described_capture_fault(metrics, &label, 0, origin_frame)
                } else if tapped.is_some_and(TrackCaptureStatus::latency_changed) {
                    "track capture stopped because plug-in delay compensation changed before the first sample.".into()
                } else {
                    "recording had no input samples; nothing was added".into()
                };
                let _ = path;
                self.error = Some(detail);
                self.status = "empty recording discarded".into();
                PublicationOutcome::failed()
            }
            FinalizedLaneOutcome::WriterFailed {
                path: _,
                error,
                partial_exists,
            } => {
                let detail = if partial_exists {
                    format!("unfinalized audio remains at {}.", partial_path(&recording.path).display())
                } else {
                    "no take file was created.".into()
                };
                self.error = Some(format!("recording writer failed: {error}. {detail}"));
                eprintln!(
                    "Rusty recording writer failed: captured_frames={}; dropped={dropped}; rate={}Hz; {error}",
                    recording.clock.committed_frames(),
                    capture_rate
                );
                self.status = "recording failed; partial take not imported".into();
                PublicationOutcome::failed()
            }
            FinalizedLaneOutcome::PublishFailed {
                path: _,
                error,
                partial_exists: _,
            } => {
                self.error = Some(error);
                self.status = "recording not added to the project".into();
                PublicationOutcome::failed()
            }
            FinalizedLaneOutcome::PrepareFailed { path, error } => {
                self.status = format!("wav take saved at {}", path.display());
                self.error = Some(format!("could not prepare the saved take: {error}"));
                PublicationOutcome::failed()
            }
        }
    }

    fn fail_prepared_group(
        &mut self,
        mut problems: Vec<String>,
        candidates: Vec<PublicationLane>,
        recovery_notes: Vec<String>,
        preserved_media: bool,
        fault_message: Option<String>,
    ) {
        let mut notes = Vec::new();
        for candidate in &candidates {
            notes.push(format!(
                "{}: recovery media at {}",
                candidate.label,
                candidate.path.display()
            ));
        }
        let preserved = preserved_media || !candidates.is_empty();
        notes.extend(recovery_notes);
        if !notes.is_empty() {
            problems.push(format!("Recovery media: {}", notes.join("; ")));
        }
        if let Some(message) = fault_message {
            problems.push(message);
        }
        self.error = Some(problems.join(" "));
        self.status = if preserved {
            "recording not added; recovery media preserved".into()
        } else {
            "recording not added to the project".into()
        };
    }

    fn publish_prepared_group_take(
        &mut self,
        recording: &ActiveRecording,
        primary: FinalizedLaneOutcome,
        secondary: Vec<FinalizedLaneOutcome>,
        recovery_warning: Option<String>,
    ) -> PublicationOutcome {
        let secondary_meta = recording.preview.take_secondary();
        if secondary_meta.len() != secondary.len() {
            self.error = Some(
                "recording finalization lost a track result; saved partials were preserved"
                    .into(),
            );
            self.status = "recording failed; results not imported".into();
            return PublicationOutcome::failed();
        }
        let capture_rate = recording.clock.sample_rate.max(1);
        let total = 1 + secondary.len();
        let timing = recording.timing;
        let first_capture = recording.clock.first_capture.load(Ordering::Acquire);
        let first_buffer_frames = if first_capture == u64::MAX {
            0
        } else {
            ns_to_frames(
                first_capture.saturating_sub(recording.armed_ns),
                capture_rate,
            )
        };
        let fault_metrics = recording.clock.fault_metrics();
        let fault_track = recording.clock.fault_track.load(Ordering::Acquire);
        let fault_label = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == fault_track)
            .map_or_else(
                || format!("track {fault_track}"),
                |track| format!("'{}'", track.name),
            );
        let mut problems = Vec::new();
        let mut recovery_notes = Vec::new();
        let mut preserved_media = false;
        let mut candidates = Vec::new();
        let mut bounds: Vec<(String, Option<u64>)> = Vec::with_capacity(total);
        let mut lane_positions: Vec<(String, Option<CaptureFaultPosition>)> =
            Vec::with_capacity(total);
        let mut dropped_total = 0_u64;
        let primary_meta = (
            recording.track_id,
            recording.path.clone(),
            recording.calibration,
            recording.output_delay_frames,
            recording.arm_frame,
            recording.dropped.load(Ordering::Relaxed),
        );
        let mut metas = std::iter::once(primary_meta).chain(secondary_meta.into_iter().map(
            |lane| {
                (
                    lane.track_id,
                    lane.path,
                    lane.calibration,
                    lane.output_delay_frames,
                    lane.arm_frame,
                    lane.dropped.load(Ordering::Relaxed),
                )
            },
        ));
        let mut outcomes = std::iter::once(primary).chain(secondary);
        for (meta, outcome) in metas.by_ref().zip(outcomes.by_ref()) {
            let (track_id, meta_path, calibration, output_delay_frames, arm_frame, dropped) = meta;
            let label = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .map_or_else(
                    || format!("track {track_id}"),
                    |track| format!("'{}'", track.name),
                );
            dropped_total = dropped_total.saturating_add(dropped);
            match outcome {
                FinalizedLaneOutcome::Ready {
                    path,
                    frames,
                    prepared,
                } => {
                    let calibrated_start = calibration
                        .filter(|_| first_capture != u64::MAX)
                        .map(|calibration| {
                            calibration.start(
                                recording.clock.live_origin_ns.saturating_add(first_capture),
                            )
                        });
                    let start_frame = calibrated_start
                        .map(|frame| frame.max(0) as u64)
                        .unwrap_or_else(|| {
                            timing.map_or_else(
                                || {
                                    aligned_start_frame(
                                        arm_frame,
                                        first_buffer_frames,
                                        output_delay_frames,
                                    )
                                },
                                |plan| plan.start,
                            )
                        });
                    let source_trim =
                        calibrated_start.map_or(0, |frame| frame.min(0).unsigned_abs());
                    let origin_frame = calibrated_start.unwrap_or_else(|| {
                        timing.map_or(start_frame as i64, |plan| plan.start as i64)
                    });
                    bounds.push((label.clone(), Some(frames)));
                    lane_positions.push((
                        label.clone(),
                        fault_metrics.map(|metrics| {
                            CaptureFaultPosition::from_lane(metrics, frames, origin_frame)
                        }),
                    ));
                    let expected_frames = recording.clock.expected_wav_frames();
                    if frames != expected_frames {
                        problems.push(format!(
                            "{label}: recording finalizer integrity check failed: finalized WAV has {frames} frames, but the committed capture endpoint requires {expected_frames} frames"
                        ));
                        recovery_notes.push(format!(
                            "{label}: recovery media at {}",
                            path.display()
                        ));
                        preserved_media = true;
                        continue;
                    }
                    if source_trim >= frames {
                        problems.push(format!(
                            "{label}: the corrected take ends before the project starts"
                        ));
                        recovery_notes.push(format!(
                            "{label}: recovery media at {}",
                            path.display()
                        ));
                        preserved_media = true;
                        continue;
                    }
                    let _ = &meta_path;
                    candidates.push(PublicationLane {
                        label,
                        track_id,
                        path,
                        frames,
                        start_frame,
                        source_trim,
                        dropped,
                        prepared: Some(prepared),
                    });
                }
                FinalizedLaneOutcome::Empty { path } => {
                    let _ = path;
                    bounds.push((label.clone(), Some(0)));
                    lane_positions.push((label.clone(), None));
                    problems.push(format!(
                        "{label}: recording had no input samples; nothing was added"
                    ));
                }
                FinalizedLaneOutcome::WriterFailed {
                    path,
                    error,
                    partial_exists,
                } => {
                    bounds.push((label.clone(), None));
                    lane_positions.push((label.clone(), None));
                    problems.push(format!("{label}: recording writer failed: {error}"));
                    let note = if partial_exists {
                        format!(
                            "{label}: recording writer failed: {error}; unfinalized audio remains at {}",
                            partial_path(&path).display()
                        )
                    } else {
                        format!("{label}: recording writer failed: {error}")
                    };
                    recovery_notes.push(note);
                    preserved_media |= partial_exists;
                }
                FinalizedLaneOutcome::PublishFailed {
                    path,
                    error,
                    partial_exists,
                } => {
                    bounds.push((label.clone(), None));
                    lane_positions.push((label.clone(), None));
                    problems.push(format!("{label}: {error}"));
                    let note = if partial_exists {
                        format!(
                            "{label}: {error}; unfinalized recovery audio remains at {}",
                            partial_path(&path).display()
                        )
                    } else {
                        format!("{label}: {error}")
                    };
                    recovery_notes.push(note);
                    preserved_media |= partial_exists;
                }
                FinalizedLaneOutcome::PrepareFailed { path, error } => {
                    bounds.push((label.clone(), None));
                    lane_positions.push((label.clone(), None));
                    problems.push(format!(
                        "{label}: could not prepare the saved take: {error}; saved at {}",
                        path.display()
                    ));
                    recovery_notes.push(format!(
                        "{label}: recovery media at {}",
                        path.display()
                    ));
                    preserved_media = true;
                }
            }
        }
        let group_fault_message = fault_metrics.map(|metrics| {
            let lane_bounds = bounds
                .iter()
                .map(|(label, frames)| match frames {
                    Some(frames) => format!("{label}={frames} frames"),
                    None => format!("{label}=failed"),
                })
                .collect::<Vec<_>>()
                .join(", ");
            let lane_extents = lane_positions
                .iter()
                .map(|(label, position)| match position {
                    Some(position) => format!("{label}: {}", position.detail()),
                    None => format!("{label}: project position unavailable"),
                })
                .collect::<Vec<_>>()
                .join("; ");
            let cause = match metrics.kind {
                CaptureFaultKind::Overflow => format!(
                    "shared capture overrun stopped the group on {fault_label}; captured frames: {}",
                    metrics.captured_frames
                ),
                CaptureFaultKind::Discontinuity => format!(
                    "input XRUN/discontinuity stopped the group; captured frames: {}",
                    metrics.captured_frames
                ),
                CaptureFaultKind::DeviceFailure => format!(
                    "capture device/backend failure stopped the group; captured frames: {}",
                    metrics.captured_frames
                ),
                CaptureFaultKind::Stalled => format!(
                    "capture watchdog stopped the group after input stopped delivering audio; captured frames: {}",
                    metrics.captured_frames
                ),
            };
            format!(
                "{cause}; lane WAV/project extents: {lane_extents}; common valid prefix bounds: {lane_bounds}. review the takes before using them."
            )
        });
        if problems.is_empty() {
            if self.clip_count() + total > MAX_CLIPS {
                let needed = self.clip_count() + total - MAX_CLIPS;
                problems.push(format!(
                    "arrangement clip limit reached; free {needed} slot{} before recording",
                    if needed == 1 { "" } else { "s" }
                ));
            }
            for candidate in &candidates {
                match self
                    .project
                    .tracks
                    .iter()
                    .find(|track| track.id == candidate.track_id)
                {
                    None => problems.push(format!(
                        "{}: track was removed; saved take at {}",
                        candidate.label,
                        candidate.path.display()
                    )),
                    Some(track) if track.frozen.is_some() => problems.push(format!(
                        "unfreeze {} before adding its take; saved take at {}",
                        candidate.label,
                        candidate.path.display()
                    )),
                    Some(_) => {}
                }
            }
        }
        if !problems.is_empty() {
            self.fail_prepared_group(
                problems,
                candidates,
                recovery_notes,
                preserved_media,
                group_fault_message,
            );
            return PublicationOutcome::failed();
        }
        let added = candidates.len();
        self.begin_recording_history_pass();
        for route in recording.preview.routes() {
            if let Some(track) = self.project.track_mut(route.track_id) {
                track.record_input = route.input;
                track.record_input_id = route.input_id;
                if let Some(channels) = route.channels {
                    track.record_input_channels = channels;
                }
            }
        }
        let mut first_clip = None;
        for lane in &mut candidates {
            let (start_ticks, ticks, placement_offset_ns) =
                self.tap_take_placement_at_rate(lane.start_frame, lane.frames - lane.source_trim, capture_rate);
            let id = self.take_next_id();
            if first_clip.is_none() {
                first_clip = Some((lane.track_id, id));
            }
            if let Some(prepared) = lane.prepared.take() {
                self.commit_prepared_media(&lane.path, prepared);
            }
            let mut audio = AudioClip::new(lane.path.clone());
            audio.placement_offset_ns = placement_offset_ns;
            audio.source_offset_frames = lane.source_trim;
            if let Some(track) = self.project.track_mut(lane.track_id) {
                track.clips.push(Clip {
                    id,
                    start: MusicalTime::from_ticks(start_ticks),
                    duration: MusicalTime::from_ticks(ticks),
                    kind: ClipKind::Audio(audio),
                    scale_override: None,
                    envelopes: Vec::new(),
                    session_capture: None,
                    take_id: None,
                    groove: None,
                    color: None,
                });
            }
            eprintln!(
                "Rusty multi-track take finished: track={}; frames={}; dropped={}; rate={}Hz; start_frame={}; generation={}",
                lane.track_id,
                lane.frames,
                lane.dropped,
                capture_rate,
                lane.start_frame,
                recording.clock.generation,
            );
        }
        self.finish_recording_history_pass();
        if let Some((track_id, clip_id)) = first_clip {
            self.selected_track = Some(track_id);
            self.selected_clip = Some(clip_id);
        }
        self.detail = Detail::Clip;
        self.dirty = true;
        let mut warnings = Vec::new();
        if let Some(message) = group_fault_message {
            warnings.push(message);
        }
        if let Some(message) = recovery_warning {
            warnings.push(message);
        }
        for lane in &candidates {
            if lane.dropped > 0 {
                warnings.push(format!(
                    "{}: recording buffer overran: {} frames were lost; later audio may be shifted earlier on the timeline; review the take before using it.",
                    lane.label, lane.dropped
                ));
            }
        }
        if warnings.is_empty() {
            self.status = format!(
                "saved {added} wav takes from {total} armed tracks • {dropped_total} dropped input frames"
            );
        } else {
            self.status = format!(
                "saved {added} common-prefix wav takes from {total} armed tracks • capture warning"
            );
        }
        let warning = (!warnings.is_empty()).then(|| warnings.join(" "));
        self.error = warning.clone();
        self.restart_after_publication(warning.clone());
        Self::publication_outcome(warning)
    }

    fn publish_finalized_group(
        &mut self,
        recording: &ActiveRecording,
        primary: Result<FinalizedRecording, String>,
        secondary: Vec<Result<FinalizedRecording, String>>,
        slot: Option<SessionRecordTarget>,
    ) {
        if secondary.is_empty() {
            self.publish_single_finished_take(recording, primary, slot);
            return;
        }
        self.publish_group_finished_take(recording, primary, secondary);
    }

    fn publish_single_finished_take(
        &mut self,
        recording: &ActiveRecording,
        result: Result<FinalizedRecording, String>,
        slot: Option<SessionRecordTarget>,
    ) {
        let capture_rate = recording.clock.sample_rate.max(1);
        let dropped = recording.dropped.load(Ordering::Relaxed);
        let fault_metrics = recording.clock.fault_metrics();
        let capture_fault = fault_metrics.is_some();
        let tapped = recording.tap.as_deref();
        let interrupted = tapped.is_some_and(TrackCaptureStatus::interrupted);
        #[cfg(feature = "native-pipewire")]
        let native_interrupted = recording.native.as_ref().is_some_and(|take| take.interrupted.load(Ordering::Acquire));
        let partial = partial_path(&recording.path);
        match result {
            Ok(take) if take.frames() > 0 => {
                let frames = take.frames();
                let path = recording.path.clone();
                let first_capture = recording.clock.first_capture.load(Ordering::Acquire);
                let first_buffer_frames = if first_capture == u64::MAX {
                    0
                } else {
                    ns_to_frames(
                        first_capture.saturating_sub(recording.armed_ns),
                        capture_rate,
                    )
                };
                let calibrated_start = recording.calibration.filter(|_| first_capture != u64::MAX).map(|calibration| {
                    calibration.start(recording.clock.live_origin_ns.saturating_add(first_capture))
                });
                let start_frame = calibrated_start.map(|frame| frame.max(0) as u64).unwrap_or_else(|| tapped.and_then(TrackCaptureStatus::first_frame).unwrap_or_else(|| {
                    recording.timing.map_or_else(|| {
                        aligned_start_frame(recording.arm_frame, first_buffer_frames, recording.output_delay_frames)
                    }, |plan| plan.start)
                }));
                let source_trim = calibrated_start.map_or(0, |frame| frame.min(0).unsigned_abs());
                let origin_frame = calibrated_start.unwrap_or_else(|| {
                    recording.timing.map_or(start_frame as i64, |plan| plan.start as i64)
                });
                let fault_position = fault_metrics
                    .map(|metrics| CaptureFaultPosition::from_lane(metrics, frames, origin_frame));
                #[cfg(feature = "native-pipewire")]
                let native_start = recording.native.as_ref().and_then(|take| take.first_frame());
                #[cfg(feature = "native-pipewire")]
                let start_frame = native_start.unwrap_or(start_frame);
                #[cfg(not(feature = "native-pipewire"))]
                let native_start: Option<u64> = None;
                let first_callback = recording.clock.first_callback.load(Ordering::Relaxed);
                let mut alignment = recording.alignment;
                alignment.first_buffer_frames = first_buffer_frames;
                // A finalized WAV only becomes a project take after a clean
                // rename. A failed rename/finalize leaves the .partial file in
                // place and never exposes a plausible complete clip.
                let publication = take.verify_path(&partial)
                    .map_err(|error| format!("verify the finalized take {}: {error}", partial.display()))
                    .and_then(|_| finalize_take(&partial, &path));
                if let Err(error) = publication {
                    self.error = Some(error);
                    self.status = "recording not added to the project".into();
                    return;
                }
                if let Some(slot) = slot {
                    let Some(plan) = recording.timing else {
                        self.status = format!("wav take saved at {}", path.display());
                        self.error = Some("the slot take has no timing plan. import the saved wav to use it.".into());
                        return;
                    };
                    if start_frame != plan.start {
                        self.status = format!("wav take saved at {}", path.display());
                        self.error = Some("the track tap missed the slot's start. import the saved wav to use it.".into());
                        return;
                    }
                    if let Err(error) = self.prepare_recorded_take(&path, take, capture_rate) {
                        self.status = format!("wav take saved at {}", path.display());
                        self.error = Some(format!("could not prepare the saved take: {error}"));
                        return;
                    }
                    let duration = self.session_take_duration(slot, plan, frames, capture_rate);
                    let inserted = self.insert_session_recording(
                        slot,
                        ClipKind::Audio(AudioClip::new(path.clone())),
                        duration,
                    );
                    if inserted {
                        self.status = if capture_fault {
                            "recorded common-prefix audio into the slot • capture warning".into()
                        } else {
                            format!("recorded audio into the slot • {dropped} dropped input frames")
                        };
                    } else {
                        self.status = format!("wav take saved at {}", path.display());
                    }
                    if let Some(position) = fault_position {
                        let warning = position.message(
                            "the slot",
                            "the contiguous prefix was saved; review the saved take.",
                        );
                        self.error = Some(if inserted {
                            warning
                        } else {
                            match self.error.take() {
                                Some(existing) => format!("{existing} {warning}"),
                                None => warning,
                            }
                        });
                    } else if interrupted || dropped > 0 {
                        self.error = Some(if inserted {
                            "audio capture was interrupted. review the saved take.".into()
                        } else {
                            match self.error.take() {
                                Some(existing) => format!("{existing} audio capture was interrupted. review the saved take."),
                                None => "audio capture was interrupted. review the saved take.".into(),
                            }
                        });
                    }
                    return;
                }
                if source_trim >= frames {
                    self.error = Some("the corrected take ends before the project starts".into());
                    self.status = format!("wav take saved at {}", path.display());
                    return;
                }
                if self.clip_count() >= MAX_CLIPS {
                    self.error = Some(format!("arrangement clip limit reached. free a slot and import the saved take at {}", path.display()));
                    self.status = format!("wav take saved • {dropped} dropped input frames");
                    return;
                }
                if !self.arrangement_tracks_unfrozen([recording.track_id]) {
                    self.status = format!("wav take saved at {}", path.display());
                    return;
                }
                if let Err(error) = self.prepare_recorded_take(&path, take, capture_rate) {
                    self.status = format!("wav take saved at {}", path.display());
                    self.error = Some(format!("could not prepare the saved take: {error}"));
                    return;
                }
                if !self.project.tracks.iter().any(|track| track.id == recording.track_id) {
                    self.error = Some(format!(
                        "the take track was removed; saved take at {}",
                        path.display()
                    ));
                    self.status = format!("wav take saved at {}", path.display());
                    return;
                }
                let (start_ticks, ticks, placement_offset_ns) =
                    self.tap_take_placement_at_rate(start_frame, frames - source_trim, capture_rate);
                let id = self.take_next_id();
                self.begin_recording_history_pass();
                for route in recording.preview.routes() {
                    if let Some(track) = self.project.track_mut(route.track_id) {
                        track.record_input = route.input;
                        track.record_input_id = route.input_id;
                        if let Some(channels) = route.channels {
                            track.record_input_channels = channels;
                        }
                    }
                }
                if let Some(track) = self.project.track_mut(recording.track_id) {
                    let mut audio = AudioClip::new(path.clone());
                    audio.placement_offset_ns = placement_offset_ns;
                    audio.source_offset_frames = source_trim;
                    track.clips.push(Clip {
                        id, start: MusicalTime::from_ticks(start_ticks),
                        duration: MusicalTime::from_ticks(ticks),
                        kind: ClipKind::Audio(audio),
                        scale_override: None,
                        envelopes: Vec::new(),
                        session_capture: None,
                        take_id: None,
                        groove: None,
                        color: None,
                    });
                    self.finish_recording_history_pass();
                    self.selected_track = Some(recording.track_id);
                    self.selected_clip = Some(id);
                    self.detail = Detail::Clip;
                    self.dirty = true;
                    self.status = if capture_fault {
                        format!(
                            "saved common-prefix wav take ({:.2}s, {} frames) to {} • capture warning",
                            frames as f64 / capture_rate as f64, frames, path.display())
                    } else {
                        format!(
                            "saved wav take ({:.2}s, {} frames) to {} • {} dropped input frames",
                            frames as f64 / capture_rate as f64, frames, path.display(), dropped)
                    };
                    let label = self
                        .project
                        .tracks
                        .iter()
                        .find(|track| track.id == recording.track_id)
                        .map_or_else(
                            || format!("track {}", recording.track_id),
                            |track| format!("'{}'", track.name),
                        );
                    let mut warnings = Vec::new();
                    if let Some(position) = fault_position {
                        warnings.push(position.message(
                            &label,
                            "kept the contiguous prefix; review the take before using it.",
                        ));
                    } else if dropped > 0 {
                        warnings.push(format!(
                            "recording buffer overran: {dropped} frames were lost. the wav was preserved, but later audio may be shifted earlier on the timeline; review the take before using it."
                        ));
                    }
                    if tapped.is_some_and(TrackCaptureStatus::latency_changed) {
                        warnings.push("track capture stopped because plug-in delay compensation changed. the contiguous portion was saved.".into());
                    } else if interrupted {
                        warnings.push("track capture stopped after a transport discontinuity or busy input queue. the contiguous portion was saved.".into());
                    }
                    #[cfg(feature = "native-pipewire")]
                    if native_interrupted {
                        warnings.push("Native capture was interrupted. Rusty saved the contiguous portion of the take.".into());
                    }
                    let warning = (!warnings.is_empty()).then(|| warnings.join(" "));
                    self.error = warning.clone();
                    let padding = recording.clock.timed_first_offset.load(Ordering::Acquire);
                    if padding > 0 {
                        self.status.push_str(&format!(" • {padding} leading frames filled with silence"));
                    }
                    if let Some(first) = native_start {
                        eprintln!("Rusty PipeWire take finished: frames={frames}; rate={}Hz; first_project_frame={first}", capture_rate);
                    } else if tapped.is_none() {
                        eprintln!(
                        "Rusty recording finished: frames={frames}; dropped={dropped}; rate={}Hz; start_frame={}; arm_frame={}; first_capture_after_arm_ms={:.2}; first_callback_after_arm_ms={:.2}; predicted_output_delay_ms={:.2}",
                        capture_rate,
                        start_frame,
                        alignment.arm_frame,
                        alignment.first_buffer_ms(capture_rate),
                        first_callback.saturating_sub(recording.armed_ns) as f64 / 1_000_000.0,
                        alignment.output_delay_ms(capture_rate),
                    );
                    }
                    self.restart_after_publication(warning);
                }
            }
            Ok(_) => {
                let _ = fs::remove_file(&partial);
                let detail = if let Some(metrics) = fault_metrics {
                    let origin_frame = recording
                        .timing
                        .map_or(recording.start_frame as i64, |plan| plan.start as i64);
                    let label = self
                        .project
                        .tracks
                        .iter()
                        .find(|track| track.id == recording.track_id)
                        .map_or_else(
                            || format!("track {}", recording.track_id),
                            |track| format!("'{}'", track.name),
                        );
                    described_capture_fault(metrics, &label, 0, origin_frame)
                } else if tapped.is_some_and(TrackCaptureStatus::latency_changed) {
                    "track capture stopped because plug-in delay compensation changed before the first sample.".into()
                } else {
                    "recording had no input samples; nothing was added".into()
                };
                self.error = Some(detail);
                self.status = "empty recording discarded".into();
            }
            Err(e) => {
                // Keep whatever reached disk, but name it honestly and never
                // present an unfinalized/truncated take as a complete clip.
                let detail = if partial.exists() {
                    format!("unfinalized audio remains at {}.", partial.display())
                } else {
                    "no take file was created.".into()
                };
                self.error = Some(format!("recording writer failed: {e}. {detail}"));
                eprintln!("Rusty recording writer failed: captured_frames={}; dropped={dropped}; rate={}Hz; {e}",
                    recording.clock.committed_frames(), capture_rate);
                self.status = "recording failed; partial take not imported".into();
            }
        }
    }

    fn begin_recording_history_pass(&mut self) {
        let selection = self.editor_selection();
        self.history.observe(&mut self.project, selection, false);
    }

    fn finish_recording_history_pass(&mut self) {
        let selection = self.editor_selection();
        self.history.observe(&mut self.project, selection, false);
    }

    /// Preserve one lane's surviving media and return `(report, media_exists)`.
    fn recover_group_media(
        label: &str,
        path: &Path,
        result: Result<FinalizedRecording, String>,
    ) -> (String, bool) {
        let partial = partial_path(path);
        match result {
            Ok(take) => match take
                .verify_path(&partial)
                .map_err(|error| format!("verify the finalized take {}: {error}", partial.display()))
                .and_then(|_| finalize_take(&partial, path))
            {
                Ok(()) => (format!("{label}: recovery media at {}", path.display()), true),
                Err(error) => {
                    if partial.exists() {
                        (
                            format!(
                                "{label}: {error}; unfinalized recovery audio remains at {}",
                                partial.display()
                            ),
                            true,
                        )
                    } else {
                        (format!("{label}: {error}"), false)
                    }
                }
            },
            Err(error) => {
                if partial.exists() {
                    (
                        format!(
                            "{label}: recording writer failed: {error}; unfinalized audio remains at {}",
                            partial.display()
                        ),
                        true,
                    )
                } else {
                    (format!("{label}: recording writer failed: {error}"), false)
                }
            }
        }
    }

    fn fail_group_publication(
        &mut self,
        mut problems: Vec<String>,
        candidates: Vec<GroupCandidate>,
        mut recovery: Vec<(String, PathBuf, Result<FinalizedRecording, String>)>,
        finalized_recovery: Vec<(String, PathBuf)>,
    ) {
        for candidate in candidates {
            recovery.push((
                candidate.label,
                candidate.path,
                Ok(candidate.take),
            ));
        }
        let mut recovery_notes = finalized_recovery
            .into_iter()
            .map(|(label, path)| format!("{label}: recovery media at {}", path.display()))
            .collect::<Vec<_>>();
        let mut preserved_media = !recovery_notes.is_empty();
        for (label, path, result) in recovery {
            let (note, preserved) = Self::recover_group_media(&label, &path, result);
            preserved_media |= preserved;
            recovery_notes.push(note);
        }
        if !recovery_notes.is_empty() {
            problems.push(format!("Recovery media: {}", recovery_notes.join("; ")));
        }
        self.error = Some(problems.join(" "));
        self.status = if preserved_media {
            "recording not added; recovery media preserved".into()
        } else {
            "recording not added to the project".into()
        };
    }

    fn publish_group_finished_take(
        &mut self,
        recording: &ActiveRecording,
        primary: Result<FinalizedRecording, String>,
        secondary: Vec<Result<FinalizedRecording, String>>,
    ) {
        let secondary_meta = recording.preview.take_secondary();
        if secondary_meta.len() != secondary.len() {
            self.error = Some(
                "recording finalization lost a track result; saved partials were preserved"
                    .into(),
            );
            self.status = "recording failed; results not imported".into();
            return;
        }
        let mut lanes = Vec::with_capacity(1 + secondary.len());
        lanes.push(FinishedLane {
            track_id: recording.track_id,
            path: recording.path.clone(),
            calibration: recording.calibration,
            output_delay_frames: recording.output_delay_frames,
            arm_frame: recording.arm_frame,
            dropped: recording.dropped.load(Ordering::Relaxed),
            result: primary,
        });
        for (lane, result) in secondary_meta.into_iter().zip(secondary) {
            lanes.push(FinishedLane {
                track_id: lane.track_id,
                path: lane.path,
                calibration: lane.calibration,
                output_delay_frames: lane.output_delay_frames,
                arm_frame: lane.arm_frame,
                dropped: lane.dropped.load(Ordering::Relaxed),
                result,
            });
        }
        let total = lanes.len();
        let capture_rate = recording.clock.sample_rate.max(1);
        let timing = recording.timing;
        let first_capture = recording.clock.first_capture.load(Ordering::Acquire);
        let first_buffer_frames = if first_capture == u64::MAX {
            0
        } else {
            ns_to_frames(
                first_capture.saturating_sub(recording.armed_ns),
                capture_rate,
            )
        };
        let mut problems = Vec::new();
        let mut recovery: Vec<(String, PathBuf, Result<FinalizedRecording, String>)> = Vec::new();
        let mut candidates: Vec<GroupCandidate> = Vec::new();
        let mut bounds: Vec<(String, Option<u64>)> = Vec::with_capacity(total);
        let mut lane_positions: Vec<(String, Option<CaptureFaultPosition>)> =
            Vec::with_capacity(total);
        let mut dropped_total = 0_u64;
        let group_fault_metrics = recording.clock.fault_metrics();
        for lane in lanes {
            let label = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == lane.track_id)
                .map_or_else(|| format!("track {}", lane.track_id), |track| format!("'{}'", track.name));
            let dropped = lane.dropped;
            dropped_total = dropped_total.saturating_add(dropped);
            let partial = partial_path(&lane.path);
            bounds.push((
                label.clone(),
                lane.result.as_ref().ok().map(FinalizedRecording::frames),
            ));
            match lane.result {
                Ok(take) if take.frames() > 0 => {
                    let frames = take.frames();
                    let calibrated_start = lane
                        .calibration
                        .filter(|_| first_capture != u64::MAX)
                        .map(|calibration| {
                            calibration.start(
                                recording.clock.live_origin_ns.saturating_add(first_capture),
                            )
                        });
                    let start_frame = calibrated_start
                        .map(|frame| frame.max(0) as u64)
                        .unwrap_or_else(|| timing.map_or_else(
                            || aligned_start_frame(lane.arm_frame, first_buffer_frames, lane.output_delay_frames),
                            |plan| plan.start,
                        ));
                    let source_trim = calibrated_start.map_or(0, |frame| frame.min(0).unsigned_abs());
                    let origin_frame = calibrated_start.unwrap_or_else(|| {
                        timing.map_or(start_frame as i64, |plan| plan.start as i64)
                    });
                    lane_positions.push((
                        label.clone(),
                        group_fault_metrics.map(|metrics| {
                            CaptureFaultPosition::from_lane(metrics, frames, origin_frame)
                        }),
                    ));
                    let validate_endpoint = recording.tap.is_none()
                        && recording.passes.is_none()
                        && recording.clock.generation != 0;
                    #[cfg(feature = "native-pipewire")]
                    let validate_endpoint = validate_endpoint && recording.native.is_none();
                    if validate_endpoint {
                        let expected_frames = recording.clock.expected_wav_frames();
                        if frames != expected_frames {
                            problems.push(format!(
                                "{label}: finalized WAV has {frames} frames, but the committed capture endpoint requires {expected_frames} frames"
                            ));
                            recovery.push((label, lane.path, Ok(take)));
                            continue;
                        }
                    }
                    if source_trim >= frames {
                        problems.push(format!(
                            "{label}: the corrected take ends before the project starts"
                        ));
                        recovery.push((label, lane.path, Ok(take)));
                        continue;
                    }
                    candidates.push(GroupCandidate {
                        label,
                        track_id: lane.track_id,
                        path: lane.path,
                        partial,
                        take,
                        frames,
                        start_frame,
                        source_trim,
                        dropped,
                    });
                }
                Ok(_) => {
                    let _ = fs::remove_file(&partial);
                    lane_positions.push((label.clone(), None));
                    problems.push(format!(
                        "{label}: recording had no input samples; nothing was added"
                    ));
                }
                Err(error) => {
                    lane_positions.push((label.clone(), None));
                    problems.push(format!("{label}: recording writer failed: {error}"));
                    recovery.push((label, lane.path, Err(error)));
                }
            }
        }
        let group_fault_message = group_fault_metrics.map(|metrics| {
            let fault_track = recording.clock.fault_track.load(Ordering::Acquire);
            let fault_label = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == fault_track)
                .map_or_else(
                    || format!("track {fault_track}"),
                    |track| format!("'{}'", track.name),
                );
            let lane_bounds = bounds
                .iter()
                .map(|(label, frames)| match frames {
                    Some(frames) => format!("{label}={frames} frames"),
                    None => format!("{label}=failed"),
                })
                .collect::<Vec<_>>()
                .join(", ");
            let lane_extents = lane_positions
                .iter()
                .map(|(label, position)| match position {
                    Some(position) => format!("{label}: {}", position.detail()),
                    None => format!("{label}: project position unavailable"),
                })
                .collect::<Vec<_>>()
                .join("; ");
            let cause = match metrics.kind {
                CaptureFaultKind::Overflow => format!(
                    "shared capture overrun stopped the group on {fault_label}; captured frames: {}",
                    metrics.captured_frames
                ),
                CaptureFaultKind::Discontinuity => format!(
                    "input XRUN/discontinuity stopped the group; captured frames: {}",
                    metrics.captured_frames
                ),
                CaptureFaultKind::DeviceFailure => format!(
                    "capture device/backend failure stopped the group; captured frames: {}",
                    metrics.captured_frames
                ),
                CaptureFaultKind::Stalled => format!(
                    "capture watchdog stopped the group after input stopped delivering audio; captured frames: {}",
                    metrics.captured_frames
                ),
            };
            format!(
                "{cause}; lane WAV/project extents: {lane_extents}; common valid prefix bounds: {lane_bounds}. review the takes before using them."
            )
        });

        if problems.is_empty() {
            // Validate the complete destination set and every target before
            // publishing any file or mutating the project.
            if self.clip_count() + total > MAX_CLIPS {
                let needed = self.clip_count() + total - MAX_CLIPS;
                problems.push(format!(
                    "arrangement clip limit reached; free {needed} slot{} before recording",
                    if needed == 1 { "" } else { "s" }
                ));
            }
            let mut destinations = std::collections::HashSet::new();
            for candidate in &candidates {
                if !destinations.insert(candidate.path.clone()) {
                    problems.push(format!(
                        "{}: duplicate take destination {}",
                        candidate.label,
                        candidate.path.display()
                    ));
                }
                match fs::symlink_metadata(&candidate.path) {
                    Ok(_) => problems.push(format!(
                        "{}: destination already exists at {}",
                        candidate.label,
                        candidate.path.display()
                    )),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => problems.push(format!(
                        "{}: cannot inspect destination {}: {error}",
                        candidate.label,
                        candidate.path.display()
                    )),
                }
                if let Err(error) = candidate.take.verify_path(&candidate.partial) {
                    problems.push(format!(
                        "{}: verify the finalized take {}: {error}",
                        candidate.label,
                        candidate.partial.display()
                    ));
                }
                match self
                    .project
                    .tracks
                    .iter()
                    .find(|track| track.id == candidate.track_id)
                {
                    None => problems.push(format!(
                        "{}: track was removed; saved partial remains at {}",
                        candidate.label,
                        candidate.partial.display()
                    )),
                    Some(track) if track.frozen.is_some() => problems.push(format!(
                        "unfreeze {} before adding its take; saved partial remains at {}",
                        candidate.label,
                        candidate.partial.display()
                    )),
                    Some(_) => {}
                }
            }
        }
        if !problems.is_empty() {
            if let Some(message) = group_fault_message {
                problems.push(message);
            }
            self.fail_group_publication(problems, candidates, recovery, Vec::new());
            return;
        }

        // Stage every completed file under its final name before touching the
        // project. A dest failure recovers media without adding any clip.
        let mut staged: Vec<GroupCandidate> = Vec::with_capacity(candidates.len());
        let mut iter = candidates.into_iter();
        while let Some(candidate) = iter.next() {
            let GroupCandidate {
                label,
                track_id,
                path,
                partial,
                take,
                frames,
                start_frame,
                source_trim,
                dropped,
            } = candidate;
            match finalize_take(&partial, &path) {
                Ok(()) => staged.push(GroupCandidate {
                    label,
                    track_id,
                    path,
                    partial,
                    take,
                    frames,
                    start_frame,
                    source_trim,
                    dropped,
                }),
                Err(error) => {
                    problems.push(format!("{label}: {error}"));
                    let finalized_recovery = staged
                        .drain(..)
                        .map(|prior| (prior.label, prior.path))
                        .collect::<Vec<_>>();
                    let mut recovery = recovery;
                    recovery.push((label, path, Ok(take)));
                    for rest in iter {
                        recovery.push((rest.label, rest.path, Ok(rest.take)));
                    }
                    if let Some(message) = group_fault_message {
                        problems.push(message);
                    }
                    self.fail_group_publication(
                        problems,
                        Vec::new(),
                        recovery,
                        finalized_recovery,
                    );
                    return;
                }
            }
        }
        let mut prepared: Vec<PreparedGroupCommit> = Vec::with_capacity(staged.len());
        let mut iter = staged.into_iter();
        while let Some(candidate) = iter.next() {
            let GroupCandidate {
                label,
                track_id,
                path,
                partial: _,
                take,
                frames,
                start_frame,
                source_trim,
                dropped,
            } = candidate;
            match self.prepare_recorded_take(&path, take, capture_rate) {
                Ok(()) => prepared.push(PreparedGroupCommit {
                    label,
                    track_id,
                    path,
                    frames,
                    start_frame,
                    source_trim,
                    dropped,
                }),
                Err(error) => {
                    problems.push(format!(
                        "{label}: could not prepare the saved take: {error}; saved at {}",
                        path.display()
                    ));
                    let mut notes = Vec::new();
                    for (rlabel, rpath, rresult) in recovery {
                        let (note, _) = Self::recover_group_media(&rlabel, &rpath, rresult);
                        notes.push(note);
                    }
                    for prior in prepared.drain(..) {
                        self.media.remove(&prior.path);
                        notes.push(format!(
                            "{}: recovery media at {}",
                            prior.label,
                            prior.path.display()
                        ));
                    }
                    notes.push(format!("{label}: recovery media at {}", path.display()));
                    for rest in iter {
                        notes.push(format!(
                            "{}: recovery media at {}",
                            rest.label,
                            rest.path.display()
                        ));
                    }
                    if !notes.is_empty() {
                        problems.push(format!("Recovery media: {}", notes.join("; ")));
                    }
                    if let Some(message) = group_fault_message {
                        problems.push(message);
                    }
                    self.error = Some(problems.join(" "));
                    self.status = "recording not added; recovery media preserved".into();
                    return;
                }
            }
        }

        let added = prepared.len();
        self.begin_recording_history_pass();
        for route in recording.preview.routes() {
            if let Some(track) = self.project.track_mut(route.track_id) {
                track.record_input = route.input;
                track.record_input_id = route.input_id;
                if let Some(channels) = route.channels {
                    track.record_input_channels = channels;
                }
            }
        }
        let mut first_clip = None;
        for lane in &prepared {
            let (start_ticks, ticks, placement_offset_ns) =
                self.tap_take_placement_at_rate(lane.start_frame, lane.frames - lane.source_trim, capture_rate);
            let id = self.take_next_id();
            if first_clip.is_none() {
                first_clip = Some((lane.track_id, id));
            }
            let mut audio = AudioClip::new(lane.path.clone());
            audio.placement_offset_ns = placement_offset_ns;
            audio.source_offset_frames = lane.source_trim;
            if let Some(track) = self.project.track_mut(lane.track_id) {
                track.clips.push(Clip {
                    id,
                    start: MusicalTime::from_ticks(start_ticks),
                    duration: MusicalTime::from_ticks(ticks),
                    kind: ClipKind::Audio(audio),
                    scale_override: None,
                    envelopes: Vec::new(),
                    session_capture: None,
                    take_id: None,
                    groove: None,
                    color: None,
                });
            }
            eprintln!(
                "Rusty multi-track take finished: track={}; frames={}; dropped={}; rate={}Hz; start_frame={}; generation={}",
                lane.track_id,
                lane.frames,
                lane.dropped,
                capture_rate,
                lane.start_frame,
                recording.clock.generation,
            );
        }
        self.finish_recording_history_pass();
        if let Some((track_id, clip_id)) = first_clip {
            self.selected_track = Some(track_id);
            self.selected_clip = Some(clip_id);
        }
        self.detail = Detail::Clip;
        self.dirty = true;
        let mut warnings = Vec::new();
        if let Some(message) = group_fault_message {
            warnings.push(message);
        }
        for lane in &prepared {
            if lane.dropped > 0 {
                warnings.push(format!(
                    "{}: recording buffer overran: {} frames were lost; later audio may be shifted earlier on the timeline; review the take before using it.",
                    lane.label, lane.dropped
                ));
            }
        }
        let warning = (!warnings.is_empty()).then(|| warnings.join(" "));
        if warning.is_none() {
            self.status = format!(
                "saved {added} wav takes from {total} armed tracks • {dropped_total} dropped input frames"
            );
        } else {
            self.status = format!(
                "saved {added} common-prefix wav takes from {total} armed tracks • capture warning"
            );
            self.error = warning.clone();
        }
        self.restart_after_publication(warning);
    }

    fn tap_take_placement_at_rate(
        &self,
        start_frame: u64,
        frames: u64,
        rate: u32,
    ) -> (i64, i64, i64) {
        let rate = rate.max(1);
        let map = self.playback_tempo_map();
        let frame_at = |tick| map.sample_frame_at(MusicalTime::from_ticks(tick), rate).unwrap_or(0);
        let start = tick_at_project_frame(map, rate, start_frame);
        let delta = i128::from(start_frame) - i128::from(frame_at(start));
        let offset_ns = (delta * 1_000_000_000 / i128::from(rate)) as i64;
        let end_frame = start_frame.saturating_add(frames);
        let mut end = tick_at_project_frame(map, rate, end_frame);
        if frame_at(end) < end_frame {
            end = end.saturating_add(1);
        }
        (start, end.saturating_sub(start).max(1), offset_ns)
    }

    #[cfg(test)]
    fn tap_take_placement(&self, start_frame: u64, frames: u64) -> (i64, i64, i64) {
        self.tap_take_placement_at_rate(start_frame, frames, self.sample_rate)
    }

    /// Detect a microphone that stopped delivering frames mid-take. The take
    /// is finalized rather than discarded: audio already written is valid and
    /// the user gets an explicit "partial take saved" error instead of a
    /// recording that silently looks alive.
    fn poll_recording_input(&mut self) {
        self.poll_publication_live_rebuild();
        if self.recorder_is_finalizing() {
            // Never fold an asynchronous take into an unrelated open History
            // gesture. Defer until that transaction commits on release/idle.
            if self.history.pending.is_some() {
                return;
            }
            let Some(completed) = self
                .recorder
                .as_ref()
                .and_then(|recording| recording.preview.poll_finalization())
            else {
                return;
            };
            let Some(recording) = self.recorder.take() else {
                return;
            };
            let slot = self.session_record_target.take();
            let queued = recording.preview.take_queued();
            let generation = recording.clock.generation;
            let prior_error = self.error.take();
            let outcome = match completed {
                Ok(group) if group.generation == generation => {
                    self.media_loader.merge_worker(group.loader);
                    self.publish_prepared_finalized_group(
                        &recording,
                        group.primary,
                        group.secondary,
                        slot,
                        group.recovery_failure,
                    )
                }
                Ok(_) => {
                    self.error = Some(
                        "recording finalization result did not match the capture generation"
                            .into(),
                    );
                    self.status = "recording failed; result ignored".into();
                    PublicationOutcome::failed()
                }
                Err(error) => {
                    self.error = Some(format!(
                        "recording finalizer failed: {error}. partial takes may remain on disk."
                    ));
                    self.status = "recording failed; partial takes not imported".into();
                    PublicationOutcome::failed()
                }
            };
            if let Some(prior) = prior_error {
                self.error = Some(match self.error.take() {
                    Some(error) => format!("{prior} {error}"),
                    None => prior,
                });
            }
            if let Some(intent) = queued {
                if !outcome.restart_eligible {
                    let existing = self.error.take().or(outcome.warning);
                    self.error = Some(match existing {
                        Some(error) => format!("{error} queued recording canceled."),
                        None => "queued recording canceled after the previous take failed.".into(),
                    });
                    self.status = "queued recording canceled".into();
                } else if self.validate_queued_recording(&intent) {
                    self.clear_publication_failure();
                    self.pending_queued_resume = Some(intent);
                    self.status = "record queued • preparing playback media…".into();
                    if self.publication_rebuild_job.is_none() {
                        let _ = self.schedule_queued_media_preparation();
                    }
                }
            }
            if let Some(job) = self.publication_rebuild_job.as_mut() {
                if self.error.is_some() {
                    job.preserve_error = self.error.clone();
                }
                if self.status.contains("queued recording canceled") {
                    job.preserve_status = Some(self.status.clone());
                }
            }
            return;
        }
        let Some(recording) = self.recorder.as_ref() else {
            return;
        };
        if recording.clock.failed.load(Ordering::Acquire)
            || recording.clock.fault_kind() == Some(CaptureFaultKind::DeviceFailure)
        {
            self.stop_after_capture_failure("capture device stopped delivering audio");
            return;
        }
        if recording.clock.group_fault.load(Ordering::Acquire) {
            self.finish_recording();
            return;
        }
        if recording.clock.timed_finished.load(Ordering::Acquire) {
            self.finish_recording();
            return;
        }
        let waiting = self.waiting_for_record_start();
        // An active writer exits only on error. Stop the input immediately
        // instead of letting the UI show a recording into a dead queue.
        if recording.worker.as_ref().is_some_and(|writer| writer.is_finished()) {
            self.finish_recording();
            return;
        }
        if recording.preview.has_secondary() && recording.preview.any_secondary_finished() {
            self.finish_recording();
            return;
        }
        if let Some(tap) = &recording.tap {
            let frames = tap.frames();
            let start = tap.first_frame();
            let interrupted = tap.interrupted();
            if interrupted || (frames == recording.progress_frames && !waiting && recording.progress_at.elapsed() >= CAPTURE_STALL_TIMEOUT) {
                self.finish_recording();
                return;
            }
            if let Some(recording) = self.recorder.as_mut() && (waiting || frames != recording.progress_frames) {
                recording.progress_frames = frames;
                recording.progress_at = Instant::now();
                if let Some(start) = start {
                    recording.start_frame = start;
                }
            }
            return;
        }
        let rate = self.sample_rate;
        let stalled_frames = {
            let Some(recording) = self.recorder.as_mut() else {
                return;
            };
            let frames = recording.clock.committed_frames();
            if waiting || frames != recording.progress_frames {
                recording.progress_frames = frames;
                recording.progress_at = std::time::Instant::now();
                #[cfg(feature = "native-pipewire")]
                if let Some(first) = recording.native.as_ref().and_then(|take| take.first_frame()) {
                    recording.start_frame = first;
                }
                let first = recording.clock.first_capture.load(Ordering::Acquire);
                if recording.timing.is_none() && first != u64::MAX {
                    let offset =
                        ns_to_frames(first.saturating_sub(recording.armed_ns), rate);
                    if offset != recording.alignment.first_buffer_frames {
                        recording.alignment.first_buffer_frames = offset;
                        recording.start_frame = recording.calibration.map_or_else(|| {
                            aligned_start_frame(recording.arm_frame, offset, recording.output_delay_frames)
                        }, |calibration| {
                            calibration.start(recording.clock.live_origin_ns.saturating_add(first)).max(0) as u64
                        });
                    }
                }
                return;
            }
            if recording.progress_at.elapsed() < CAPTURE_STALL_TIMEOUT {
                return;
            }
            frames
        };
        let seconds = stalled_frames as f64 / self.sample_rate as f64;
        #[cfg(feature = "native-pipewire")]
        if self.recorder.as_ref().is_some_and(|recording| recording.native.is_some()) {
            if let Some(recording) = self.recorder.as_ref() {
                recording.clock.note_capture_stall();
            }
            self.finish_recording();
            let outcome = self.error.take().unwrap_or_else(|| self.status.clone());
            self.error = Some(format!("native capture stopped delivering audio. {outcome}"));
            return;
        }
        if let Some(recording) = self.recorder.as_ref() {
            recording.clock.note_capture_stall();
        }
        self.stop_after_capture_failure(&format!("recording input stopped delivering frames at {seconds:.2}s"));
    }

    fn stop_after_capture_failure(&mut self, message: &str) {
        eprintln!("Rusty capture interrupted: {message}");
        self.audio_health.missing_jack_capture = self.recorder.as_ref()
            .and_then(|recording| recording.input_stream.as_ref()?.jack_route());
        self.audio_health.probed_at = None;
        self.stop_after_stream_failure();
        let outcome = self.error.take().unwrap_or_else(|| self.status.clone());
        self.error = Some(format!("{message}. {outcome}"));
        self.status = "recording stopped: capture interrupted".into();
    }

    fn jack_capture_routes(&self) -> Vec<(Arc<CaptureClock>, daw_engine::driver::JackRoute)> {
        let active = self.recorder.as_ref().and_then(|recording| Some((Arc::clone(&recording.clock), recording.input_stream.as_ref()?.jack_route()?)));
        active.into_iter().chain(self.input_probes.values().filter_map(|probe| {
            let input = probe.input.as_ref().ok()?;
            Some((Arc::clone(&input.clock), input.stream.jack_route()?))
        })).collect()
    }

    fn capture_target_snapshot(
        &self,
        track_ids: &[u64],
    ) -> Result<Vec<QueuedCaptureTarget>, String> {
        if track_ids.is_empty() {
            return Err("no armed audio track remains".into());
        }
        if track_ids.len() > 1 {
            let plans = self.plan_capture_targets(track_ids)?;
            return Ok(plans
                .into_iter()
                .map(|plan| {
                    let saved_id = plan.source.saved_id().into_owned();
                    let track_name = self
                        .project
                        .tracks
                        .iter()
                        .find(|track| track.id == plan.track_id)
                        .map_or_else(|| format!("track {}", plan.track_id), |track| track.name.clone());
                    let jack_peers = (plan.source.id.host() == cpal::HostId::Jack)
                        .then(|| self.saved_jack_capture_peers(plan.track_id))
                        .flatten();
                    QueuedCaptureTarget {
                        track_id: plan.track_id,
                        track_name,
                        source_id: plan.source.id,
                        source_saved_id: saved_id,
                        source_label: plan.source.label,
                        channels: plan.channels,
                        jack_peers,
                    }
                })
                .collect());
        }
        let track_id = track_ids[0];
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id && track.kind == TrackKind::Audio)
        else {
            return Err(format!("armed track {track_id} is no longer an audio track"));
        };
        if track.input_tap.is_some() {
            return Err(format!(
                "'{}' uses an input tap; it cannot be queued during audio finalization.",
                track.name
            ));
        }
        let (source, channels) = self.track_capture_settings(Some(track_id))?;
        let jack_peers = (source.id.host() == cpal::HostId::Jack)
            .then(|| self.saved_jack_capture_peers(track_id))
            .flatten();
        Ok(vec![QueuedCaptureTarget {
            track_id,
            track_name: track.name.clone(),
            source_id: source.id.clone(),
            source_saved_id: source.saved_id().into_owned(),
            source_label: source.label.clone(),
            channels,
            jack_peers,
        }])
    }

    /// Retain at most one explicit next Record press while the previous take
    /// finishes off the UI thread.
    fn queue_recording_during_finalization(&mut self) {
        let Some(recording) = self.recorder.as_ref() else {
            return;
        };
        if recording.preview.has_queued() {
            self.status = "record queued • stop or escape to cancel".into();
            return;
        }
        if !armed_midi_track_ids(&self.project).is_empty() {
            self.error = Some(
                "MIDI recording cannot be queued while an audio take finalizes. wait for the take to finish."
                    .into(),
            );
            return;
        }
        let armed = armed_audio_track_ids(&self.project);
        if armed.is_empty() {
            self.error = Some("queued recording canceled: no armed audio track remains.".into());
            return;
        }
        if self
            .project
            .tracks
            .iter()
            .any(|track| armed.contains(&track.id) && track.frozen.is_some())
        {
            self.error = Some("queued recording canceled: an armed track is frozen.".into());
            return;
        }
        self.capture_devices_now();
        let targets = match self.capture_target_snapshot(&armed) {
            Ok(targets) => targets,
            Err(error) => {
                self.error = Some(format!("cannot queue recording: {error}"));
                return;
            }
        };
        let cursor_frame = self.playhead_frame;
        let resolved_cursor_frame = self.recording_cursor_on_saved_map(cursor_frame);
        let plan = self.recording_plan_for_saved_cursor(resolved_cursor_frame);
        let intent = QueuedRecordIntent {
            context_generation: self.recording_context_generation,
            cursor_frame,
            resolved_cursor_frame,
            plan,
            plan_revision: self.recording_plan_revision,
            sample_rate: self.sample_rate,
            audio_reconfig_generation: self.audio_reconfig_generation,
            was_playing: self.playing,
            transport_revision: self.transport_context_revision,
            view: self.view,
            playback_view: self.playback_view,
            project_name: self.project.name.clone(),
            project_path: self.project_path.clone(),
            targets,
        };
        if let Some(recording) = self.recorder.as_ref() {
            recording.preview.set_queued(Some(intent));
        }
        self.status = "record queued • stop or escape to cancel".into();
    }

    fn cancel_queued_recording(&mut self, message: impl Into<String>) -> bool {
        self.error = Some(message.into());
        self.status = "queued recording canceled".into();
        false
    }

    /// Recording-plan inputs (count-in, punch, loop) are bound into queued
    /// intent. Any mutation invalidates and cancels it immediately, so a
    /// temporary change and revert cannot resurrect an automatic take.
    fn note_recording_plan_changed(&mut self) {
        self.recording_plan_revision = self.recording_plan_revision.wrapping_add(1);
        let pending = self.pending_queued_resume.take().is_some();
        let active_queued = if let Some(recording) = self.recorder.as_ref() {
            let mut control = recording.preview.control.lock().unwrap();
            control.queued.take().is_some()
        } else {
            false
        };
        if pending || active_queued {
            self.recording_context_generation =
                self.recording_context_generation.wrapping_add(1);
            self.error = Some("queued recording canceled: the recording plan changed.".into());
            self.status = "queued recording canceled".into();
        }
    }

    fn cancel_queued_recording_for_audio_reconfiguration(&mut self, reason: &str) -> bool {
        let mut canceled = self.pending_queued_resume.take().is_some();
        if let Some(recording) = self.recorder.as_ref() {
            let mut control = recording.preview.control.lock().unwrap();
            canceled |= control.queued.take().is_some();
        }
        if canceled {
            self.recording_context_generation =
                self.recording_context_generation.wrapping_add(1);
            self.error = Some(format!("queued recording canceled: {reason}"));
            self.status = "queued recording canceled".into();
        }
        canceled
    }

    /// Clear a published-but-not-started queued take because the recording
    /// context changed. Returns true when an intent was canceled.
    fn cancel_pending_queued_recording(&mut self, message: Option<&str>) -> bool {
        let canceled = self.pending_queued_resume.take().is_some();
        if canceled {
            self.recording_context_generation =
                self.recording_context_generation.wrapping_add(1);
            if let Some(message) = message {
                self.error = Some(message.into());
                self.status = "queued recording canceled".into();
            }
        }
        canceled
    }

    /// Revalidate a queued intent against the live project, route and
    /// transport context. Failures cancel explicitly without mutating state.
    fn validate_queued_recording(&mut self, intent: &QueuedRecordIntent) -> bool {
        if self.recorder.is_some()
            || self.midi_take.is_some()
            || self.session_performance.is_some()
            || self.session_record_target.is_some()
        {
            return self.cancel_queued_recording(
                "queued recording canceled: another take is active.",
            );
        }
        if intent.was_playing && self.playback_output_missing_for_recording() {
            return self.cancel_queued_recording(
                "queued recording canceled: the audio output is not available.",
            );
        }
        if let Some(previous) = self.error.take() {
            return self.cancel_queued_recording(format!("{previous} queued recording canceled."));
        }
        if self.recording_context_generation != intent.context_generation
            || self.view != intent.view
            || self.playback_view != intent.playback_view
        {
            return self.cancel_queued_recording(
                "queued recording canceled: the recording view or context changed.",
            );
        }
        if self.transport_context_revision != intent.transport_revision {
            return self.cancel_queued_recording(
                "queued recording canceled: a later seek or Return changed the transport position.",
            );
        }
        if self.audio_reconfig_generation != intent.audio_reconfig_generation
            || self.sample_rate != intent.sample_rate
        {
            return self.cancel_queued_recording(
                "queued recording canceled: the audio clock or sample rate changed.",
            );
        }
        if self.follows_stream_rate() && self.play_sample_rate() != intent.sample_rate {
            return self.cancel_queued_recording(
                "queued recording canceled: the sound server sample rate changed.",
            );
        }
        if self.recording_plan_revision != intent.plan_revision
            || intent.plan != self.recording_plan_for_saved_cursor(intent.resolved_cursor_frame)
        {
            return self.cancel_queued_recording(
                "queued recording canceled: the recording plan changed.",
            );
        }
        if self.project.name != intent.project_name
            || self.project_path != intent.project_path
        {
            return self.cancel_queued_recording("queued recording canceled: the project changed.");
        }
        if !armed_midi_track_ids(&self.project).is_empty() {
            return self.cancel_queued_recording(
                "queued recording canceled: a MIDI track became armed while audio finalization drained.",
            );
        }
        let armed = armed_audio_track_ids(&self.project);
        let expected = intent
            .targets
            .iter()
            .map(|target| target.track_id)
            .collect::<Vec<_>>();
        if armed != expected {
            return self.cancel_queued_recording(
                "queued recording canceled: the armed tracks changed.",
            );
        }
        if !self.arrangement_tracks_unfrozen(expected.iter().copied()) {
            self.status = "queued recording canceled".into();
            return false;
        }
        if self.clip_count() + expected.len() > MAX_CLIPS {
            let needed = self.clip_count() + expected.len() - MAX_CLIPS;
            return self.cancel_queued_recording(format!(
                "queued recording canceled: free {needed} arrangement clip slot{} before recording (limit {MAX_CLIPS}).",
                if needed == 1 { "" } else { "s" }
            ));
        }
        for target in &intent.targets {
            let Some(track) = self.project.tracks.iter().find(|track| {
                track.id == target.track_id && track.kind == TrackKind::Audio
            }) else {
                return self.cancel_queued_recording(format!(
                    "queued recording canceled: track {} is no longer an audio track.",
                    target.track_id
                ));
            };
            if track.name != target.track_name {
                return self.cancel_queued_recording(format!(
                    "queued recording canceled: track {} changed from '{}' to '{}'.",
                    target.track_id, target.track_name, track.name
                ));
            }
            if track.input_tap.is_some() {
                return self.cancel_queued_recording(format!(
                    "queued recording canceled: '{}' changed to an input tap.",
                    track.name
                ));
            }
            let (source, channels) = match self.track_capture_settings(Some(target.track_id)) {
                Ok(settings) => settings,
                Err(error) => {
                    return self.cancel_queued_recording(format!(
                        "queued recording canceled: '{}': {error}",
                        track.name
                    ));
                }
            };
            if source.id != target.source_id
                || source.saved_id().as_ref() != target.source_saved_id.as_str()
                || source.label != target.source_label
                || channels != target.channels
            {
                return self.cancel_queued_recording(format!(
                    "queued recording canceled: the input route for '{}' changed ({} → {}).",
                    track.name, target.source_label, source.label
                ));
            }
            if source.id.host() == cpal::HostId::Jack
                && self.saved_jack_capture_peers(target.track_id) != target.jack_peers
            {
                return self.cancel_queued_recording(format!(
                    "queued recording canceled: the saved JACK capture route for '{}' changed.",
                    track.name
                ));
            }
        }
        if !intent.was_playing {
            if self.playing {
                return self.cancel_queued_recording(
                    "queued recording canceled: the transport started.",
                );
            }
            if self.playhead_frame != intent.cursor_frame {
                return self.cancel_queued_recording(
                    "queued recording canceled: the playhead moved.",
                );
            }
        } else if !self.playing {
            return self.cancel_queued_recording(
                "queued recording canceled: the transport stopped.",
            );
        }
        if self.settings.calibration_job.is_some() {
            return self.cancel_queued_recording(
                "queued recording canceled: the latency measurement occupies the input.",
            );
        }
        true
    }

    /// Pause without starting a MIDI monitor graph that would consume the
    /// prepared media override before the queued take's transport compiles.
    fn pause_playback_for_queued_recording(&mut self) {
        self.pending_empty_lane_seek = None;
        if self.playing && self.playback_view == View::Session {
            self.sync_session_active();
        }
        self.finish_midi_take();
        self.finish_automation_writes();
        self.playing = false;
        self.park_driver();
        self.midi_reset_routing();
        self.playing = false;
        self.schedule = ArrangementSchedule::default();
        self.status = "paused".into();
    }

    /// Revalidate and start a queued take. Media preparation must already be
    /// available in `prepared_live_media_override` when this is called from
    /// publication polling.
    fn resume_queued_recording(&mut self, intent: QueuedRecordIntent) -> bool {
        if !self.validate_queued_recording(&intent) {
            return false;
        }
        let expected = intent
            .targets
            .iter()
            .map(|target| target.track_id)
            .collect::<Vec<_>>();
        if !intent.was_playing {
            self.playhead_frame = intent.resolved_cursor_frame;
        } else {
            // Restart from the explicit queued cursor, never the later live
            // transport position that advanced while the previous take drained.
            self.pause_playback_for_queued_recording();
            self.playhead_frame = intent.resolved_cursor_frame;
            self.playing = false;
        }
        eprintln!(
            "Rusty queued recording start: context={}; cursor={}; resolved_cursor={}; plan_start={}; tracks={:?}",
            intent.context_generation,
            intent.cursor_frame,
            intent.resolved_cursor_frame,
            intent.plan.start,
            expected
        );
        self.start_audio_take_for(None, None, Some(intent.plan));
        if self.recorder.is_none() {
            if self.error.is_none() {
                self.error = Some("queued recording could not start; nothing was recorded.".into());
            }
            self.status = "queued recording canceled".into();
            false
        } else {
            true
        }
    }

    fn resolve_record_dispatch(&self) -> Result<RecordDispatch, String> {
        let armed_audio = armed_audio_track_ids(&self.project);
        let armed_midi = armed_midi_track_ids(&self.project);
        if !armed_audio.is_empty() && !armed_midi.is_empty() {
            return Err(format!(
                "{} audio track{} and {} MIDI track{} are armed. disarm one kind before recording.",
                armed_audio.len(),
                if armed_audio.len() == 1 { "" } else { "s" },
                armed_midi.len(),
                if armed_midi.len() == 1 { "" } else { "s" }
            ));
        }
        if !armed_audio.is_empty() {
            return Ok(RecordDispatch::Audio {
                targets: armed_audio,
                arm_selected: false,
            });
        }
        if !armed_midi.is_empty() {
            if armed_midi.len() > 1 {
                return Err("multiple MIDI tracks are armed; disarm all but one.".into());
            }
            return Ok(RecordDispatch::Midi {
                track_id: armed_midi[0],
                arm_selected: false,
            });
        }
        match self.selected_track.and_then(|id| {
            self.project
                .tracks
                .iter()
                .find(|track| track.id == id)
                .map(|track| (id, track.kind))
        }) {
            Some((id, TrackKind::Audio)) => Ok(RecordDispatch::Audio {
                targets: vec![id],
                arm_selected: true,
            }),
            Some((id, TrackKind::Midi)) => Ok(RecordDispatch::Midi {
                track_id: id,
                arm_selected: true,
            }),
            _ => Ok(RecordDispatch::Audio {
                targets: Vec::new(),
                arm_selected: false,
            }),
        }
    }

    fn toggle_recording(&mut self) {
        if self.settings.calibration_job.is_some() {
            self.error = Some("finish the latency measurement before recording".into());
            return;
        }
        if self.recorder_is_finalizing() {
            // A draining take must never reinterpret Record as Pause merely
            // because a rebuilt monitor driver reports `recording_start == 0`.
            self.queue_recording_during_finalization();
            return;
        }
        if self.waiting_for_record_start() && self.session_record_target.is_some() {
            self.cancel_session_take();
            return;
        }
        if self.waiting_for_record_start() {
            self.pause_playback();
            return;
        }
        if self.pending_queued_resume.is_some()
            && self.recorder.is_none()
            && self.midi_take.is_none()
        {
            self.status = "record queued • preparing playback media…".into();
            return;
        }
        if self.midi_take.is_some() {
            let slot_take = self.session_record_target.is_some();
            self.finish_midi_take();
            if self.playing && !slot_take { self.restart_for_edit(); }
        } else if self.recorder.is_some() {
            if !self.begin_finalize_recording_async() {
                self.finish_recording();
            }
        } else if self.session_performance.is_some() {
            self.end_arrangement_performance();
        } else if self.playing && self.playback_view == View::Session {
            self.begin_arrangement_performance();
        } else if !self.playing && self.view == View::Session {
            if self.performance_start_blocked(self.playhead_frame) {
                return;
            }
            self.session_active.clear();
            self.session_scene = None;
            self.start_playback_inner(false, None, None, true);
        } else {
            // Resolve the complete armed set before dispatch; selection only
            // matters for the legacy no-arm selected-track shortcut.
            let dispatch = match self.resolve_record_dispatch() {
                Ok(dispatch) => dispatch,
                Err(error) => {
                    self.error = Some(error);
                    self.status = "recording not started".into();
                    return;
                }
            };
            match dispatch {
                RecordDispatch::Midi {
                    track_id,
                    arm_selected,
                } => {
                    if !self.arrangement_tracks_unfrozen([track_id]) {
                        return;
                    }
                    self.start_midi_take(track_id);
                    if self.midi_take.is_some() && arm_selected {
                        self.arm_track_after_recording_start(track_id);
                    }
                }
                RecordDispatch::Audio {
                    targets,
                    arm_selected: _,
                } => {
                    if !self.arrangement_tracks_unfrozen(targets.iter().copied()) {
                        return;
                    }
                    // Arm only after a successful start, whether the target
                    // was the selected no-arm shortcut or a newly created
                    // audio track. Failed preflight leaves project/History and
                    // the live monitor graph untouched.
                    self.start_recording();
                    if let Some(id) = self.recorder.as_ref().map(|recording| recording.track_id)
                        && !self.project.track_mut(id).is_some_and(|track| track.armed)
                    {
                        self.arm_track_after_recording_start(id);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod recorder_tests {
    use super::*;
    use daw_engine::driver::JackRoute;

    #[test]
    fn track_post_mixer_take_matches_pdc_output_and_reopens_at_the_exact_sample() {
        let dir = std::env::temp_dir().join(format!("rusty-tap-take-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source_path = dir.join("source.wav");
        let take_path = dir.join("take.wav");
        let (rate, start, length) = (48_000, 173, 2601);
        let spec = hound::WavSpec {
            channels: 2, sample_rate: rate,
            bits_per_sample: 32, sample_format: hound::SampleFormat::Float,
        };
        let mut wav = hound::WavWriter::create(&source_path, spec).unwrap();
        for index in 0..10_000 {
            wav.write_sample((index as f32 * 0.021).sin() * 0.19).unwrap();
            wav.write_sample((index as f32 * 0.033).cos() * 0.13).unwrap();
        }
        wav.finalize().unwrap();

        let mut studio = Studio::with_sample_rate(rate);
        studio.project = Project::new("Track tap PDC", Tempo::from_bpm(120.0).unwrap());
        studio.project.metronome_enabled = false;
        studio.view = View::Arrangement;
        studio.next_id = 100;
        studio.decode_cached(&source_path).unwrap();
        let mut source = Track::new(1, "Source", TrackKind::Audio);
        source.volume = 0.5;
        source.pan = -0.25;
        source.effects.push(BuiltinEffect::new(BuiltinEffectKind::Limiter));
        source.clips.push(Clip {
            id: 20, start: MusicalTime::ZERO, duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Audio(AudioClip::new(source_path)),
            scale_override: None, groove: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            color: None,
        });
        let mut slower = Track::new(3, "Slower silent return", TrackKind::Return);
        slower.effects = vec![BuiltinEffect::new(BuiltinEffectKind::Limiter); 2];
        let mut target = Track::new(2, "Track take", TrackKind::Audio);
        let tap = AudioInputTap::Track { track_id: 1, stage: TrackTapStage::PostMixer };
        target.input_tap = Some(tap);
        target.muted = true; // capture stays open, and monitoring cannot double the reference.
        target.armed = true;
        studio.project.tracks = vec![source, target, slower];

        let graph = studio.compiled_graph_with_live(false).unwrap();
        let source_delay = graph.node_output_latency(Studio::tap_input_node(2).unwrap()).unwrap() as usize;
        let master_delay = graph.node_output_latency(MASTER_ID).unwrap() as usize;
        assert!(source_delay > 0 && master_delay > source_delay);
        let (mut reference_control, mut reference) = daw_engine::create_engine(graph);
        reference_control.immediate(EngineCommand::Play).unwrap();
        let mut expected = vec![0.0; 2 * (start + length + master_delay)];
        reference.process_interleaved(&mut expected, 2);
        let expected = &expected[2 * (start + master_delay)..];

        let graph = studio.compiled_graph_with_live(false).unwrap();
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut vec![0.0; 2 * start], 2);
        let (recording, capture) = studio.prepare_track_take(take_path.clone(), 2, tap, None).unwrap();
        studio.recorder = Some(recording);
        controller.start_track_capture(capture).unwrap();
        engine.process_interleaved(&mut vec![0.0; 2 * (length + source_delay)], 2);
        studio.finish_recording();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let file = hound::WavReader::open(&take_path).unwrap();
        let captured = file.into_samples::<f32>().collect::<Result<Vec<_>, _>>().unwrap();
        assert!(expected.iter().any(|sample| sample.abs() > 0.02));
        assert_eq!(captured, expected, "the recorded post-mixer WAV differs from the aligned source");

        let saved = serde_json::to_vec(&studio.project).unwrap();
        studio.project = load_project_bytes(&saved).unwrap().project;
        studio.media.clear();
        studio.decode_cached(&dir.join("source.wav")).unwrap();
        studio.decode_cached(&take_path).unwrap();
        let take = &studio.project.tracks[1].clips[0];
        let ClipKind::Audio(audio) = &take.kind else { panic!("expected an audio take") };
        assert_eq!(
            studio.tick_to_frame(take.start.ticks())
                .saturating_add_signed(audio_placement_offset_frames(audio, rate)), start as u64
        );
        assert_ne!(audio.placement_offset_ns, 0);
        studio.project.tracks[0].muted = true;
        studio.project.tracks[1].muted = false;
        studio.project.tracks[1].armed = false;
        let replay_graph = studio.compiled_graph_with_live(false).unwrap();
        let replay_delay = replay_graph.node_output_latency(MASTER_ID).unwrap() as usize;
        let (mut replay_control, mut replay) = daw_engine::create_engine(replay_graph);
        replay_control.immediate(EngineCommand::Play).unwrap();
        let mut reopened = vec![0.0; 2 * (start + length + replay_delay)];
        replay.process_interleaved(&mut reopened, 2);
        assert_eq!(&reopened[2 * (start + replay_delay)..], expected, "reopened take moved on playback");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn session_view_recording_checks_the_arrangement_clip_limit_before_arming() {
        let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut studio = Studio::new(&creation, None);
        studio.view = View::Session;
        let track = &mut studio.project.tracks[0];
        let template = track.clips[0].clone();
        track.clips = (100..)
            .take(MAX_CLIPS - 2)
            .map(|id| Clip { id, ..template.clone() })
            .collect();
        assert_eq!(studio.clip_count(), MAX_CLIPS);
        let before = studio.project.clone();

        studio.start_recording();

        assert_eq!(studio.project, before);
        assert!(studio.recorder.is_none());
        assert!(studio.error.as_deref().unwrap().contains("free an arrangement clip slot"));
    }

    #[test]
    fn arrangement_transport_record_rejects_frozen_target_while_session_is_visible() {
        let mut studio = Studio::with_sample_rate(48_000);
        // Global Record follows the running transport even when the user
        // switches which view is visible.
        studio.playing = true;
        studio.playback_view = View::Arrangement;
        studio.view = View::Session;
        let mut track = Track::new(1, "Frozen Audio", TrackKind::Audio);
        // An unavailable source prevents even the unguarded path from opening a stream.
        track.input_tap = Some(AudioInputTap::Track {
            track_id: 99,
            stage: TrackTapStage::PostMixer,
        });
        track.frozen = Some(daw_core::FrozenRender {
            path: "unused.wav".into(),
            frames: 1,
        });
        studio.project.tracks = vec![track];
        studio.selected_track = Some(1);
        let before = studio.project.clone();

        studio.toggle_recording();

        assert_eq!(studio.project, before);
        assert!(studio.recorder.is_none());
        assert!(studio.view == View::Session);
        assert!(studio.error.as_deref().is_some_and(|error| error.starts_with("unfreeze")));
    }

    #[test]
    fn brief201_stopped_session_record_never_arms_or_records_into_a_frozen_arrangement_target() {
        // With the transport stopped and Session visible, global Record now
        // starts a Session performance capture (brief 440) instead of an
        // Arrangement audio take, so the original brief 201 scenario maps to
        // this one: the frozen target is never armed and no take is opened.
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Session;
        let mut track = Track::new(1, "Frozen Audio", TrackKind::Audio);
        track.input_tap = Some(AudioInputTap::Track {
            track_id: 99,
            stage: TrackTapStage::PostMixer,
        });
        track.frozen = Some(daw_core::FrozenRender {
            path: "unused.wav".into(),
            frames: 1,
        });
        studio.project.tracks = vec![track];
        studio.selected_track = Some(1);
        let before = studio.project.clone();

        studio.toggle_recording();

        assert_eq!(studio.project, before);
        assert!(!studio.project.tracks[0].armed);
        assert!(studio.recorder.is_none() && studio.midi_take.is_none());
        assert!(studio.session_performance.is_none());
        assert!(studio.view == View::Session);
    }

    #[test]
    fn pre_roll_buffers_are_discarded_before_recording_start() {
        assert_eq!(capture_arm_slice(0, 5_000_000, 4, 1_000), None);
        assert_eq!(capture_arm_slice(1_200_000, 0, 4, 1_000), Some((0, 1_200_000)));
        assert_eq!(capture_arm_slice(1_200_000, u64::MAX, 4, 1_000), None);
        // A buffer spanning the boundary begins at its first on-boundary sample.
        assert_eq!(
            capture_arm_slice(0, 2_000_000, 4, 1_000),
            Some((2, 2_000_000))
        );
    }

    #[test]
    fn input_selector_rejects_output_monitor_loopbacks() {
        assert!(is_physical_capture_source("alsa_input.usb-air", "AIR 192 6 Analog Stereo"));
        assert!(!is_physical_capture_source("alsa_output.test.monitor", "Custom label"));
        assert!(!is_physical_capture_source("other", "Monitor of AIR 192 6 Analog Stereo"));
    }

    #[test]
    fn alsa_capture_remains_selectable_without_pulse_and_preserves_saved_ids() {
        let sources = capture_sources_for_backend(Backend::Alsa, Err("offline".into())).unwrap();
        let source = select_track_capture_source(None, None, &sources).unwrap();
        assert_eq!(source.id.host(), cpal::HostId::Alsa);
        let reopened = select_track_capture_source(Some(&source.saved_id()), None, &sources).unwrap();
        assert_eq!(reopened.id, source.id);
        assert!(select_track_capture_source(Some("absent-pulse-source"), None, &sources).is_err());
        assert!(capture_sources_for_backend(Backend::PulseAudio, Err("offline".into())).is_err());
    }

    #[test]
    fn a_relabelled_alsa_input_keeps_its_pcm_and_rejects_a_same_name_replacement() {
        let source = |card: &str, label: &str| CaptureSource {
            id: cpal::DeviceId::new(cpal::HostId::Alsa, format!("hw:CARD={card},DEV=0")),
            label: label.to_owned(),
            channels: 2,
        };
        let previous = source("A6", "Original label");
        let key = previous.saved_id();
        let renamed = [source("A6", "New label"), source("Other", "Original label")];
        let selected = select_track_capture_source(Some(&key), Some(&previous.label), &renamed).unwrap();
        assert_eq!(selected.label, "New label");
        assert!(select_track_capture_source(Some(&key), Some(&previous.label), &renamed[1..]).is_err());

        let defaults = capture_sources_for_backend(Backend::Alsa, Err("offline".into())).unwrap();
        assert_eq!(select_track_capture_source(Some("default"), Some("ALSA default PCM (stereo)"), &defaults).unwrap().saved_id(), ALSA_DEFAULT_INPUT);
        assert!(select_track_capture_source(Some("default"), Some("Unknown input"), &defaults).is_err());
    }

    #[test]
    fn explicit_missing_input_errors_even_when_another_device_has_the_same_label() {
        let source = |id| CaptureSource {
            id: cpal::DeviceId::new(cpal::HostId::PulseAudio, id),
            label: "AIR 192 6 Analog Stereo".into(),
            channels: 2,
        };
        let sources = [source("test_a"), source("test_b")];
        assert_eq!(select_capture_source(None, &sources).unwrap().id, sources[0].id);
        assert_eq!(
            select_capture_source(Some(&sources[1].id), &sources).unwrap().id,
            sources[1].id
        );
        assert!(select_capture_source(Some(&sources[1].id), &sources[..1]).is_err());
        let label = sources[1].label.as_str();
        assert!(select_track_capture_source(None, Some(label), &sources).is_err());
        assert_eq!(select_track_capture_source(None, Some(label), &sources[..1]).unwrap().id, sources[0].id);
        assert_eq!(select_track_capture_source(Some("test_b"), Some(label), &sources).unwrap().id, sources[1].id);
        assert!(select_track_capture_source(Some("test_b"), Some(label), &sources[..1]).is_err());
    }

    #[test]
    fn alignment_accounts_for_first_buffer_and_output_delay() {
        assert_eq!(ns_to_frames(6_000_000, 44_100), 264);
        assert_eq!(aligned_start_frame(1_000, 264, 441), 823);
        // Never underflow before the project start.
        assert_eq!(aligned_start_frame(100, 0, 441), 0);
        assert_eq!(frames_to_ticks(44_100, 44_100, 120.0), 2 * PPQ);
        assert_eq!(frames_to_ticks(0, 44_100, 120.0), 0);
    }

    #[test]
    fn single_track_overflow_stops_at_common_prefix_and_ignores_recovered_capacity() {
        let (producer, mut consumer) = rtrb::RingBuffer::<StereoFrame>::new(2);
        let (done, _done_rx) = std::sync::mpsc::sync_channel(1);
        let clock = Arc::new(CaptureClock {
            sample_rate: 1_000,
            ..CaptureClock::default()
        });
        let dropped = Arc::new(AtomicU64::new(0));
        let mut sink = CaptureSink {
            timed_next_frame: None,
            physical_channels: 1,
            selected_channels: InputChannelMap::Mono(0).byte_offsets(),
            producer,
            dropped: Arc::clone(&dropped),
            monitor: Arc::new(RecordingMonitor::new()),
            clock: Arc::clone(&clock),
            done,
        };
        let armed_ns = arm_capture(&clock);
        let frame = |value: f32| value.to_le_bytes().to_vec();
        for (index, value) in [0.1_f32, 0.2, 0.3, 0.4, 0.5, 0.6].into_iter().enumerate() {
            CaptureSinkCore::write_at(&mut sink, &frame(value), armed_ns + index as u64 * 1_000_000);
        }
        assert_eq!(clock.committed_frames(), 2);
        assert_eq!(dropped.load(Ordering::Acquire), 0);
        assert!(clock.is_stopped());
        assert!(clock.group_fault.load(Ordering::Acquire));
        assert_eq!(clock.fault_frame.load(Ordering::Acquire), 2);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), 2);
        assert_eq!(consumer.pop().unwrap().left, 0.1);
        assert_eq!(consumer.pop().unwrap().left, 0.2);
        assert!(consumer.pop().is_err());
        // Capacity recovered after the writer drained, but later callbacks are
        // ignored instead of appending a discontinuous tail.
        for index in 6..10 {
            CaptureSinkCore::write_at(
                &mut sink,
                &frame(index as f32 / 10.0),
                armed_ns + index as u64 * 1_000_000,
            );
        }
        assert_eq!(clock.committed_frames(), 2);
        assert!(consumer.pop().is_err());
    }

    #[test]
    fn selected_channel_meters_before_arm_and_keeps_raw_samples_in_wav() {
        let lanes = [0.125_f32, -0.375, -0.0625, 0.25];
        let bytes = lanes.into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>();
        for (channels, expected_peak, expected_samples) in [
            (InputChannelMap::Mono(0), 0.125, vec![lanes[0], lanes[2]]),
            (InputChannelMap::Mono(1), 0.375, vec![lanes[1], lanes[3]]),
            (InputChannelMap::Stereo(0), 0.375, lanes.to_vec()),
        ] {
            let (producer, mut consumer) = rtrb::RingBuffer::<StereoFrame>::new(4);
            let (done, _callback_done) = std::sync::mpsc::sync_channel(1);
            let clock = Arc::new(CaptureClock::default());
            let monitor = Arc::new(RecordingMonitor::new());
            let mut sink = CaptureSink {
                timed_next_frame: None,
                physical_channels: 2,
                selected_channels: channels.byte_offsets(),
                producer,
                dropped: Arc::new(AtomicU64::new(0)),
                monitor: Arc::clone(&monitor),
                clock: Arc::clone(&clock),
                done,
            };
            pulseaudio::RecordSink::write(&mut sink, &bytes);
            assert_eq!(f32::from_bits(clock.meter_peak.load(Ordering::Relaxed)), expected_peak);
            assert_ne!(clock.last_buffer_ns.load(Ordering::Acquire), u64::MAX);
            // Maturity 6: the monitor ring is fed before the take arms, so an
            // armed track is heard at once. The WAV queue still waits for arm.
            assert_eq!(monitor.next_index(), 2);
            assert_eq!(clock.committed_frames(), 0);
            assert!(consumer.pop().is_err());

            clock.input_age_ns.store(u64::MAX, Ordering::Relaxed);
            let armed_ns = arm_capture(&clock);
            pulseaudio::RecordSink::write(&mut sink, &bytes);
            assert!(consumer.pop().is_err(), "stale pre-roll must stay out of the take");
            assert_eq!(clock.first_capture.load(Ordering::Acquire), u64::MAX);

            clock.input_age_ns.store(0, Ordering::Relaxed);
            pulseaudio::RecordSink::write(&mut sink, &bytes);
            assert!(clock.first_capture.load(Ordering::Acquire) >= armed_ns);
            assert_eq!(clock.committed_frames(), 2);
            let mut cursor = 0;
            assert_eq!(
                monitor.take(&mut cursor),
                match channels {
                    InputChannelMap::Mono(0) => StereoFrame { left: lanes[0], right: lanes[0] },
                    InputChannelMap::Mono(1) => StereoFrame { left: lanes[1], right: lanes[1] },
                    InputChannelMap::Stereo(0) => StereoFrame { left: lanes[0], right: lanes[1] },
                    _ => unreachable!("legacy test channel"),
                },
            );
            drop(sink);

            let path = std::env::temp_dir().join(format!(
                "rusty-capture-channel-{}-{channels:?}.wav",
                std::process::id(),
            ));
            let wav_channels = channels.wav_channels();
            let writer = spawn_wav_writer(
                path.clone(),
                consumer,
                Arc::new(AtomicBool::new(true)),
                48_000,
                wav_channels,
                Arc::new(CapturePreview::new()),
            ).unwrap();
            assert_eq!(writer.join().unwrap().unwrap().frames(), 2);
            let mut wav = hound::WavReader::open(&path).unwrap();
            assert_eq!(wav.spec().channels, wav_channels);
            let samples = wav.samples::<f32>().collect::<Result<Vec<_>, _>>().unwrap();
            assert_eq!(samples, expected_samples);
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn growing_preview_keeps_full_timeline_in_bounded_bins() {
        let preview = CapturePreview::new();
        let (stride, initial) = preview.snapshot();
        assert!(initial.is_empty());
        {
            let mut bins = preview.bins.lock().unwrap();
            for index in 0..PREVIEW_BINS {
                bins.push(match index {
                    1 => 0.8,
                    n if n == PREVIEW_BINS - 1 => 0.7,
                    _ => 0.25,
                });
            }
        }
        let (stride_after_compaction, peaks) = preview.snapshot();
        assert_eq!(stride_after_compaction, stride * 2);
        assert_eq!(peaks.len(), PREVIEW_BINS / 2);
        assert_eq!(peaks.first(), Some(&0.8));
        assert_eq!(peaks.last(), Some(&0.7));
        assert_eq!(peaks.len() as u64 * stride_after_compaction, PREVIEW_BINS as u64 * stride);
    }

    #[test]
    #[ignore = "requires isolated PulseAudio, ALSA default routed to its sink, and a disposable HOME"]
    fn private_pulse_switches_inputs_and_recovers_take_after_disconnect() {
        fn pactl(args: &[&str]) -> String {
            let result = std::process::Command::new("pactl").args(args).output().unwrap();
            assert!(result.status.success(), "{:?}: {}", args, String::from_utf8_lossy(&result.stderr));
            String::from_utf8(result.stdout).unwrap()
        }

        fn wait_for(mut condition: impl FnMut() -> bool) {
            let deadline = Instant::now() + Duration::from_secs(4);
            while !condition() {
                assert!(Instant::now() < deadline, "input lifecycle step timed out");
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        let server = std::env::var("PULSE_SERVER").unwrap();
        assert!(server.starts_with("unix:/tmp/rusty-capture-lifecycle."));
        let home = std::env::var("HOME").unwrap();
        assert!(home.starts_with("/tmp/rusty-capture-lifecycle."));
        let modules = pactl(&["list", "short", "modules"]);
        let alternate_module = modules.lines().find(|line| {
            line.contains("source_name=qa_alt_input")
        }).unwrap().split_whitespace().next().unwrap();
        let input_count = || {
            pactl(&["list", "short", "source-outputs"]).lines().filter(|line| {
                line.split_whitespace().nth(2).is_some_and(|client| client != "-")
            }).count()
        };
        let source_id = |index| if index % 2 == 0 { "qa_synthetic_input" } else { "qa_alt_input" };

        let mut studio = Studio::with_sample_rate(44_100);
        studio.backend = Backend::Alsa;
        studio.add_audio_track();
        let track_id = studio.selected_track.unwrap();
        let ctx = eg_test_context();
        for index in 0..75 {
            let track = studio.project.track_mut(track_id).unwrap();
            track.record_input_id = Some(source_id(index).into());
            track.record_input_channels = [
                RecordInputChannels::Mono1, RecordInputChannels::Stereo, RecordInputChannels::Mono2,
            ][index % 3];
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.draw_hardware_controls(ui));
            });
            wait_for(|| {
                studio.poll_track_input(&ctx);
                matches!(studio.track_input_status(track_id), TrackInputStatus::Ready { .. })
            });
            assert_eq!(input_count(), 1);
        }

        let track = studio.project.track_mut(track_id).unwrap();
        track.record_input_id = Some("qa_alt_input".into());
        track.record_input_channels = RecordInputChannels::Mono2;
        wait_for(|| {
            studio.poll_track_input(&ctx);
            matches!(studio.track_input_status(track_id), TrackInputStatus::Ready { .. })
        });
        studio.start_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        assert_eq!(input_count(), 1, "recording must reuse the meter stream");
        wait_for(|| {
            studio.poll_recording_input();
            studio.recorder.as_ref().is_some_and(|recording| recording.progress_frames >= 4_410)
        });

        pactl(&["unload-module", alternate_module]);
        wait_for(|| {
            studio.poll_recording_input();
            studio.recorder.is_none()
        });
        assert!(studio.error.as_deref().unwrap().contains("stopped delivering"));
        let track = studio.project.tracks.iter().find(|track| track.id == track_id).unwrap();
        assert_eq!(track.clips.len(), 1);
        let ClipKind::Audio(audio) = &track.clips[0].kind else {
            panic!("the recoverable recording must be an audio clip")
        };
        let wav = hound::WavReader::open(&audio.source).unwrap();
        assert!(wav.duration() >= 4_410);
        assert_eq!(wav.spec().channels, 1);
        wait_for(|| input_count() == 0);

        studio.capture_devices = None;
        studio.poll_track_input(&ctx);
        assert!(matches!(studio.track_input_status(track_id), TrackInputStatus::Unavailable(_)));
        studio.project.track_mut(track_id).unwrap().record_input_id = Some("qa_synthetic_input".into());
        wait_for(|| {
            studio.poll_track_input(&ctx);
            matches!(studio.track_input_status(track_id), TrackInputStatus::Ready { .. })
        });
        assert_eq!(input_count(), 1);
        drop(studio);
        wait_for(|| input_count() == 0);
    }

    #[test]
    fn partial_suffix_is_explicit_and_failed_writer_leaves_no_take() {
        let base = std::env::temp_dir().join(format!(
            "rustie-record-partial-test-{}",
            std::process::id()
        ));
        let take = base.join("Take.wav");
        let partial = partial_path(&take);
        assert_eq!(partial.file_name().unwrap(), "Take.wav.partial");
        // A missing parent directory makes the exclusive claim fail before
        // the worker starts, and nothing appears under the final take name.
        let (_producer, consumer) = rtrb::RingBuffer::<StereoFrame>::new(8);
        let stopped = Arc::new(AtomicBool::new(false));
        let writer = spawn_wav_writer(partial.clone(), consumer, stopped, 48_000, 2, Arc::new(CapturePreview::new()));
        assert!(writer.is_err());
        assert!(!take.exists());
        assert!(!partial.exists());
    }

    #[test]
    fn concurrent_take_paths_preserve_the_existing_partial_and_final_files() {
        let dir = std::env::temp_dir().join(format!("rusty-take-collision-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let take = dir.join("take.wav");
        let partial = partial_path(&take);
        fs::write(&partial, b"unpublished take").unwrap();
        let (_producer, consumer) = rtrb::RingBuffer::<StereoFrame>::new(8);
        let collision = spawn_wav_writer(partial.clone(), consumer, Arc::new(AtomicBool::new(true)),
            48_000, 2, Arc::new(CapturePreview::new()));
        assert!(collision.is_err());
        fs::write(&take, b"prior take").unwrap();
        assert!(finalize_take(&partial, &take).is_err());
        assert_eq!(fs::read(&take).unwrap(), b"prior take");
        assert_eq!(fs::read(&partial).unwrap(), b"unpublished take");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn take_publication_falls_back_to_an_atomic_no_clobber_link() {
        let dir = std::env::temp_dir().join(format!("rusty-take-link-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let take = dir.join("take.wav");
        let partial = partial_path(&take);
        let unsupported = |_: &Path, _: &Path| Err(std::io::Error::from_raw_os_error(libc::EOPNOTSUPP));
        let (mut producer, consumer) = rtrb::RingBuffer::<StereoFrame>::new(8);
        producer.push(StereoFrame { left: 0.125, right: -0.25 }).unwrap();
        let writer = spawn_wav_writer(partial.clone(), consumer, Arc::new(AtomicBool::new(true)),
            48_000, 2, Arc::new(CapturePreview::new())).unwrap();
        let finalized = writer.join().unwrap().unwrap();
        let original = fs::read(&partial).unwrap();
        publish_take(&partial, &take, unsupported).unwrap();
        finalized.verify_path(&take).unwrap();
        assert!(!partial.exists());
        fs::write(&partial, b"next take").unwrap();
        let error = publish_take(&partial, &take, unsupported).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&take).unwrap(), original);
        assert_eq!(fs::read(&partial).unwrap(), b"next take");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "writes and reopens a 30-minute WAV and disk cache"]
    fn thirty_minute_take_finalizes_and_reopens_without_resident_decode() {
        let rate = 48_000;
        let frames = 30 * 60 * u64::from(rate);
        let dir = std::env::temp_dir().join(format!("rusty-long-take-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let take = dir.join("take.wav");
        let cache = dir.join("media");
        let project_file = dir.join("long-take.rusty");
        let mut studio = Studio::with_sample_rate(rate);
        studio.project = Project::new("Long take", Tempo::from_bpm(120.0).unwrap());
        studio.project.prepare_session().unwrap();
        studio.project.metronome_enabled = false;
        studio.project.tracks = vec![Track::new(1, "Take", TrackKind::Audio)];
        studio.next_id = 2;
        studio.media_loader = MediaLoader::new(cache.clone(), true);

        let stop = Arc::new(AtomicBool::new(false));
        let preview = Arc::new(CapturePreview::new());
        let (mut producer, consumer) = rtrb::RingBuffer::new(rate as usize * 2);
        let partial = partial_path(&take);
        let worker = spawn_wav_writer(partial.clone(), consumer, Arc::clone(&stop), rate, 2,
            Arc::clone(&preview)).unwrap();
        studio.recorder = Some(ActiveRecording {
            input_stream: None, #[cfg(feature = "native-pipewire")] native: None, tap: None, timing: None, stop, worker: Some(worker),
            dropped: Arc::new(AtomicU64::new(0)), path: take.clone(), track_id: 1,
            start_frame: 0, arm_frame: 0, armed_ns: 0, clock: Arc::new(CaptureClock::default()), calibration: None,
            output_delay_frames: 0, preview, alignment: RecordingAlignment::default(),
            progress_frames: 0, progress_at: Instant::now(), passes: None,
        });
        let pattern: [StereoFrame; 2048] = std::array::from_fn(|i| StereoFrame {
            left: (i as f32 + 1.0) / 8192.0,
            right: -(i as f32 + 3.0) / 16384.0,
        });
        let mut remaining = frames;
        while remaining != 0 {
            let mut chunk = &pattern[..remaining.min(pattern.len() as u64) as usize];
            remaining -= chunk.len() as u64;
            while !chunk.is_empty() {
                (_, chunk) = producer.push_partial_slice(chunk);
                if !chunk.is_empty() {
                    assert!(!studio.recorder.as_ref().unwrap().worker.as_ref().unwrap().is_finished());
                    std::thread::sleep(Duration::from_micros(100));
                }
            }
        }
        drop(producer);
        assert!(partial.is_file() && !take.exists());
        let began = Instant::now();
        studio.finish_recording();
        let finalize_ms = began.elapsed().as_millis();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(!partial.exists());
        let mut wav = hound::WavReader::open(&take).unwrap();
        assert_eq!(u64::from(wav.duration()), frames);
        assert_eq!(wav.spec().channels, 2);
        let prepared = &studio.media[&take];
        let AudioAsset::Streamed(asset) = prepared.asset.as_ref() else { panic!("take must stream") };
        assert!(prepared.resident_pcm.borrow().is_none());
        assert_eq!(asset.source_frame_count(), frames);
        let live_id = asset.id;
        let retained_pcm = prepared.asset.retained_pcm_bytes().unwrap();
        assert!(retained_pcm < 50_000_000);
        assert_eq!(studio.media_loader.decoder_calls(), 0);
        assert_eq!(studio.media_loader.largest_candidate_pcm(), 0);
        assert!(!cache.exists(), "Stop must not build the converted cache");

        let mut graph = studio.compiled_graph().unwrap();
        let mut head = [StereoFrame::ZERO; daw_engine::MAX_BLOCK];
        graph.render_block(0, &mut head);
        let mut reference = GraphBuilder::new(rate);
        reference.add_node(NodeSpec::audio(1, Source::Samples {
            frames: Arc::from(&pattern[..daw_engine::MAX_BLOCK]), start_frame: 0,
        })).add_node(NodeSpec::master(2));
        reference.route(1, 2, 1.0);
        let mut expected = [StereoFrame::ZERO; daw_engine::MAX_BLOCK];
        reference.build().unwrap().render_block(0, &mut expected);
        assert!(expected.iter().any(|frame| frame.left > 0.0 && frame.right < 0.0));
        assert_eq!(head, expected);
        assert!(studio.media[&take].resident_pcm.borrow().is_none());
        fs::write(&project_file, serde_json::to_vec(&studio.project).unwrap()).unwrap();
        drop((graph, studio));

        let mut reopened = Studio::with_sample_rate(rate);
        reopened.media_loader = MediaLoader::new(cache.clone(), true);
        let reopen_started = Instant::now();
        reopened.load_project_path(project_file.clone());
        let first_reopen_ms = reopen_started.elapsed().as_millis();
        assert!(reopened.error.is_none(), "{:?}", reopened.error);
        assert_eq!(reopened.media_loader.decoder_calls(), 1);
        let classification_pcm = reopened.media_loader.largest_candidate_pcm();
        assert!(retained_pcm + classification_pcm < 50_000_000);
        let prepared = &reopened.media[&take];
        let AudioAsset::Streamed(asset) = prepared.asset.as_ref() else { panic!("reopened take must stream") };
        let canonical_id = asset.id;
        assert_ne!(canonical_id, live_id);
        assert_eq!(asset.source_frame_count(), frames);
        let mut reader = asset.blocking_reader().unwrap();
        for at in [0, 2047, frames / 2 + 321, frames - 1] {
            wav.seek(at as u32).unwrap();
            let mut samples = wav.samples::<f32>();
            let expected = pattern[at as usize % pattern.len()];
            assert_eq!(samples.next().unwrap().unwrap().to_bits(), expected.left.to_bits());
            assert_eq!(samples.next().unwrap().unwrap().to_bits(), expected.right.to_bits());
            let mut pcm = [StereoFrame::ZERO];
            assert_eq!(reader.read_at(at, &mut pcm).unwrap(), 1);
            assert_eq!(pcm[0], expected);
        }
        let mut graph = reopened.compiled_graph().unwrap();
        let mut reopened_head = [StereoFrame::ZERO; daw_engine::MAX_BLOCK];
        graph.render_block(0, &mut reopened_head);
        assert_eq!(reopened_head, head);
        drop((graph, reopened, reader, wav));
        let mut warm = Studio::with_sample_rate(rate);
        warm.media_loader = MediaLoader::new(cache, true);
        warm.load_project_path(project_file);
        assert!(warm.error.is_none(), "{:?}", warm.error);
        assert_eq!(warm.media_loader.decoder_calls(), 0);
        assert_eq!(warm.media[&take].asset.id(), canonical_id);
        let source = canonical_id.content_digest;
        let temporary = live_id.content_digest;
        eprintln!("take_frames={frames} canonical_sha256={source:02x?} live_pcm_id={temporary:02x?} finalize_ms={finalize_ms} first_reopen_ms={first_reopen_ms} retained_pcm_bytes={retained_pcm} classification_peak_pcm_bytes={classification_pcm} first_reopen_decodes=1 second_reopen_decodes=0");
        drop(warm);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn writer_drains_published_tail_when_capture_stops() {
        let take = std::env::temp_dir().join(format!(
            "rustie-record-drain-test-{}.wav.partial",
            std::process::id()
        ));
        let (mut producer, consumer) = rtrb::RingBuffer::<StereoFrame>::new(16);
        let stopped = Arc::new(AtomicBool::new(false));
        let writer = spawn_wav_writer(take.clone(), consumer, Arc::clone(&stopped), 48_000, 2, Arc::new(CapturePreview::new()))
            .unwrap();
        for index in 0..128 {
            while producer.push(StereoFrame::ZERO).is_err() {
                assert!(!writer.is_finished(), "writer failed before frame {index}");
                std::thread::yield_now();
            }
        }
        drop(producer);
        stopped.store(true, Ordering::Release);
        let written = writer.join().unwrap().unwrap().frames();
        let wav = hound::WavReader::open(&take).unwrap();
        let _ = fs::remove_file(&take);
        assert_eq!(written, 128);
        assert_eq!(wav.duration(), 128);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn full_disk_writer_exits_without_waiting_for_capture_stop() {
        let (mut producer, consumer) = rtrb::RingBuffer::<StereoFrame>::new(2048);
        for _ in 0..2048 {
            producer.push(StereoFrame::ZERO).unwrap();
        }
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopped);
        let output = fs::OpenOptions::new().write(true).open("/dev/full").unwrap();
        let writer = std::thread::spawn(move || {
            write_take(output, consumer, || stop.load(Ordering::Acquire), 48_000, 2,
                Arc::new(CapturePreview::new()), None, None)
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while !writer.is_finished() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        let exited_while_capturing = writer.is_finished();
        stopped.store(true, Ordering::Release);
        assert!(writer.join().unwrap().is_err());
        assert!(exited_while_capturing);
    }

    #[test]
    fn wav_writer_round_trips_stereo_samples() {
        let root = std::env::temp_dir();
        let file = root.join(format!("rustie-stereo-record-test-{}-{}.wav",
            std::process::id(), std::thread::current().name().unwrap_or("writer")));
        let (mut producer, consumer) = rtrb::RingBuffer::<StereoFrame>::new(512);
        let done = Arc::new(AtomicBool::new(false));
        let writer = spawn_wav_writer(file.clone(), consumer, Arc::clone(&done), 48_000, 2, Arc::new(CapturePreview::new())).unwrap();
        for i in 0..160 {
            producer.push(StereoFrame { left: i as f32 / 320.0,
                right: -(i as f32 / 320.0) }).unwrap();
        }
        done.store(true, Ordering::Release);
        assert_eq!(writer.join().unwrap().unwrap().frames(), 160);
        let mut source = hound::WavReader::open(&file).unwrap();
        assert_eq!(source.spec().channels, 2);
        assert_eq!(source.spec().sample_rate, 48_000);
        let samples: Vec<f32> = source.samples::<f32>().map(Result::unwrap).collect();
        assert_eq!(samples.len(), 320);
        assert!((samples[318] - 159.0 / 320.0).abs() < 1e-6);
        assert!((samples[319] + 159.0 / 320.0).abs() < 1e-6);
        let _ = fs::remove_file(file);
    }

    /// End-to-end synthetic take through the *same* bounded ring, writer,
    /// finalize/rename and WAV decoder used by microphone capture. The click
    /// must survive exactly at 2.000 s and the saved project must reopen with
    /// a real waveform and the click at the expected project frame.
    #[test]
    fn ten_second_synthetic_take_saves_reopens_and_keeps_transient_position() {
        let rate = 44_100_u32;
        let frames = u64::from(rate) * 10;
        let click_at = u64::from(rate) * 2;
        let base = std::env::temp_dir().join(format!(
            "rustie-record-take-test-{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&base);
        let take = base.join("Take-10s.wav");
        let partial = partial_path(&take);

        let (mut producer, consumer) = rtrb::RingBuffer::<StereoFrame>::new(
            usize::try_from(frames).unwrap() + 1024,
        );
        let stopped = Arc::new(AtomicBool::new(false));
        let writer = spawn_wav_writer(partial.clone(), consumer, Arc::clone(&stopped), rate, 2, Arc::new(CapturePreview::new()))
            .unwrap();
        let mut phase = 0.0_f32;
        let step = std::f32::consts::TAU * 220.0 / rate as f32;
        for index in 0..frames {
            let sample = if index >= click_at && index < click_at + 64 {
                0.9 * if index == click_at { 1.0 } else { -1.0 }
            } else {
                0.05 * phase.sin()
            };
            phase += step;
            producer
                .push(StereoFrame {
                    left: sample,
                    right: -sample,
                })
                .unwrap();
        }
        stopped.store(true, Ordering::Release);
        assert_eq!(writer.join().unwrap().unwrap().frames(), frames);
        finalize_take(&partial, &take).unwrap();

        // Header and sample-count evidence from the actual file.
        let mut wav = hound::WavReader::open(&take).unwrap();
        let spec = wav.spec();
        assert_eq!(spec.channels, 2);
        assert_eq!(spec.sample_rate, rate);
        assert_eq!(spec.bits_per_sample, 32);
        assert_eq!(spec.sample_format, hound::SampleFormat::Float);
        let samples = wav.samples::<f32>().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(samples.len() as u64, frames * 2);
        let actual_click = samples
            .as_chunks::<2>().0.iter()
            .position(|frame| frame[0].abs() > 0.5)
            .unwrap() as u64;
        assert_eq!(actual_click, click_at);

        // A take armed at 5.000 s with a 10 ms output delay and a 3 ms first
        // buffer lands at 4.993 s; the click is then at 6.993 s in the project.
        let arm_frame = u64::from(rate) * 5;
        let start_frame = aligned_start_frame(
            arm_frame,
            ns_to_frames(3_000_000, rate),
            ns_to_frames(10_000_000, rate),
        );
        let start_ticks = frames_to_ticks(start_frame, rate, 120.0);
        let mut project = Project::new("Take round-trip", Tempo::default());
        let mut track = Track::new(1, "Vocals", TrackKind::Audio);
        track.clips.push(Clip {
            id: 2,
            start: MusicalTime::from_ticks(start_ticks),
            duration: MusicalTime::from_ticks(frames_to_ticks(frames, rate, 120.0)),
            kind: ClipKind::Audio(AudioClip {
                source: take.clone(),
                warped: false,
                warp: None,
                source_offset_frames: 0,
                placement_offset_ns: 0,
                gain: 1.0,
                fade_in_ms: 0,
                fade_out_ms: 0, reversed: false, pitch_semitones: 0.0, fine_cents: 0.0,
                crossfade_in_ms: None,
                crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
            }),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        project.tracks.push(track);

        // Project JSON round-trip, then decode through the reopen path.
        let bytes = serde_json::to_vec_pretty(&project).unwrap();
        let reopened: Project = serde_json::from_slice(&bytes).unwrap();
        let ClipKind::Audio(audio) = &reopened.tracks[0].clips[0].kind else {
            panic!("expected audio clip");
        };
        let Source::Samples {
            frames: decoded, ..
        } = decode_to_source(&audio.source, rate, 0).unwrap()
        else {
            panic!("decoded take is not sample data");
        };
        assert_eq!(decoded.len(), frames as usize);
        // Non-silent waveform peaks (the UI derives its waveform from these).
        let step = (decoded.len() / 1200).max(1);
        let peaks = decoded
            .chunks(step)
            .map(|block| {
                block
                    .iter()
                    .fold(0.0_f32, |peak, frame| {
                        peak.max(frame.left.abs()).max(frame.right.abs())
                    })
            })
            .collect::<Vec<_>>();
        assert!(peaks.iter().any(|peak| *peak > 0.5));
        let project_click = reopened
            .tempo_map
            .sample_frame_at(reopened.tracks[0].clips[0].start, rate)
            .unwrap()
            + click_at;
        // Tick quantisation is 1/960 of a beat (~23 frames at 120 BPM), so
        // compare within one tick rather than demanding sample-exact ticks.
        let expected_click = u64::from(rate) * 6_993_000 / 1_000_000;
        assert!(
            project_click.abs_diff(expected_click) <= 23,
            "project click {project_click} vs expected {expected_click}"
        );

        // The same reopened take must survive the production mixdown path as
        // real non-silent audio at the expected project position.
        let clip_frame = reopened
            .tempo_map
            .sample_frame_at(reopened.tracks[0].clips[0].start, rate)
            .unwrap();
        let mut builder = GraphBuilder::new(rate);
        builder.add_node(NodeSpec::audio(
            1,
            Source::TrimmedSamples {
                frames: Arc::clone(&decoded),
                start_frame: clip_frame,
                end_frame: clip_frame + frames,
                source_offset_frames: 0,
                gain: 1.0,
                fade_in_frames: 0,
                fade_out_frames: 0,
                play: daw_engine::ClipPlayback::NORMAL,
            },
        ));
        builder.add_node(NodeSpec::master(MASTER_ID));
        builder.route(1, MASTER_ID, 1.0);
        let export = base.join("export.wav");
        let export_frames = clip_frame + frames;
        let peak = render_mix_to_wav(builder.build().unwrap(), &ArrangementSchedule::default(), export_frames, &export, rate)
            .unwrap();
        assert!(peak > 0.5, "exported take peak {peak}");
        let mut exported = hound::WavReader::open(&export).unwrap();
        assert_eq!(exported.spec().channels, 2);
        assert_eq!(exported.spec().sample_rate, rate);
        assert_eq!(exported.len() as u64, export_frames * 2);
        let exported_samples = exported
            .samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let exported_click = exported_samples
            .as_chunks::<2>().0.iter()
            .position(|frame| frame[0].abs() > 0.5)
            .unwrap() as u64;
        assert_eq!(exported_click, clip_frame + click_at);
        let _ = fs::remove_file(&export);

        let _ = fs::remove_file(&take);
        let _ = fs::remove_dir(&base);
    }

    #[test]
    fn empty_take_is_invalid_not_a_completed_clip() {
        let file = std::env::temp_dir().join(format!(
            "rustie-empty-take-test-{}.wav",
            std::process::id()
        ));
        let partial = partial_path(&file);
        let (_producer, consumer) = rtrb::RingBuffer::<StereoFrame>::new(8);
        let stopped = Arc::new(AtomicBool::new(true));
        let writer = spawn_wav_writer(partial.clone(), consumer, stopped, 44_100, 2, Arc::new(CapturePreview::new())).unwrap();
        assert_eq!(writer.join().unwrap().unwrap().frames(), 0);
        let _ = fs::remove_file(&partial);
        assert!(!file.exists());
    }

    // ---- Queue 01 private deterministic capture controls -----------------
    // The tag function below is the same exact dyadic counter used by the
    // Launch Queue capture_check.py control: ten distinct four-bar passes
    // with 20 distinct lane digests at 48 kHz.

    fn fixture_tags(rate: u32, take: u64, frames: usize) -> (Vec<f32>, Vec<f32>) {
        let total = 8usize * rate as usize;
        let start = (take as usize - 1) * total + 1;
        let left = (0..frames)
            .map(|i| (start + (i * 257) % total) as f32 / 134_217_728.0)
            .collect();
        let right = (0..frames)
            .map(|i| -((start + (i * 4093 + 31) % total) as f32) / 134_217_728.0)
            .collect();
        (left, right)
    }

    fn fixture_bytes(rate: u32, take: u64, frames: usize) -> (Vec<f32>, Vec<f32>, Vec<u8>) {
        let (left, right) = fixture_tags(rate, take, frames);
        let mut bytes = Vec::with_capacity(frames * 8);
        for index in 0..frames {
            bytes.extend_from_slice(&left[index].to_le_bytes());
            bytes.extend_from_slice(&right[index].to_le_bytes());
        }
        (left, right, bytes)
    }

    struct TestTakeDir {
        previous: Option<PathBuf>,
        dir: PathBuf,
    }

    impl TestTakeDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "rusty-q01-{tag}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let previous = TEST_TAKE_DIR.with(|slot| slot.replace(Some(dir.clone())));
            Self { previous, dir }
        }
    }

    impl Drop for TestTakeDir {
        fn drop(&mut self) {
            TEST_TAKE_DIR.with(|slot| *slot.borrow_mut() = self.previous.take());
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    struct TestTransportGuard {
        previous: bool,
    }

    impl TestTransportGuard {
        fn enable() -> Self {
            let previous = TEST_TRANSPORT_ENABLED.with(|enabled| enabled.replace(true));
            Self { previous }
        }
    }

    impl Drop for TestTransportGuard {
        fn drop(&mut self) {
            TEST_TRANSPORT_ENABLED.with(|enabled| enabled.set(self.previous));
        }
    }

    fn wait_for_publication_job(studio: &mut Studio, purpose: PublicationRebuildPurpose) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_none() {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(
                started.elapsed() < Duration::from_millis(300),
                "publication handover poll blocked UI: {:?}",
                started.elapsed()
            );
            assert!(
                Instant::now() < deadline,
                "publication job never started: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            studio.publication_rebuild_job.as_ref().unwrap().purpose,
            purpose
        );
    }

    struct FakeFanoutGuard {
        previous_queue: Option<Vec<CaptureFanoutSink>>,
        previous_error: Option<String>,
        previous_prepare_error: Option<String>,
        previous_jack_events: Vec<Vec<Vec<String>>>,
        previous_jack_error: Option<String>,
        previous_transport: bool,
        previous_starts: u64,
        previous_events: Vec<&'static str>,
    }

    impl FakeFanoutGuard {
        fn enable() -> Self {
            let previous_queue =
                TEST_FANOUT_QUEUE.with(|queue| queue.borrow_mut().replace(Vec::new()));
            let previous_error =
                TEST_FANOUT_ERROR.with(|slot| slot.borrow_mut().take());
            let previous_prepare_error =
                TEST_FANOUT_PREPARE_ERROR.with(|slot| slot.borrow_mut().take());
            let previous_jack_events =
                TEST_JACK_RESTORE_EVENTS.with(|events| std::mem::take(&mut *events.borrow_mut()));
            let previous_jack_error =
                TEST_JACK_RESTORE_ERROR.with(|slot| slot.borrow_mut().take());
            let previous_transport =
                TEST_TRANSPORT_ENABLED.with(|enabled| enabled.replace(false));
            let previous_starts = TEST_TRANSPORT_STARTS.with(|starts| starts.replace(0));
            let previous_events =
                TEST_EVENTS.with(|events| std::mem::take(&mut *events.borrow_mut()));
            Self {
                previous_queue,
                previous_error,
                previous_prepare_error,
                previous_jack_events,
                previous_jack_error,
                previous_transport,
                previous_starts,
                previous_events,
            }
        }

        fn enable_transport(self) -> Self {
            TEST_TRANSPORT_ENABLED.with(|enabled| enabled.set(true));
            self
        }

        fn fail_next(self, message: &str) -> Self {
            TEST_FANOUT_ERROR.with(|slot| *slot.borrow_mut() = Some(message.into()));
            self
        }

        fn fail_next_prepare(self, message: &str) -> Self {
            TEST_FANOUT_PREPARE_ERROR.with(|slot| *slot.borrow_mut() = Some(message.into()));
            self
        }

        fn fail_next_jack_restore(self, message: &str) -> Self {
            TEST_JACK_RESTORE_ERROR.with(|slot| *slot.borrow_mut() = Some(message.into()));
            self
        }

        fn jack_restores(&self) -> Vec<Vec<Vec<String>>> {
            TEST_JACK_RESTORE_EVENTS.with(|events| events.borrow().clone())
        }

        fn transport_starts(&self) -> u64 {
            TEST_TRANSPORT_STARTS.with(|starts| starts.get())
        }

        fn events(&self) -> Vec<&'static str> {
            TEST_EVENTS.with(|events| events.borrow().clone())
        }
    }

    impl Drop for FakeFanoutGuard {
        fn drop(&mut self) {
            TEST_FANOUT_QUEUE.with(|queue| *queue.borrow_mut() = self.previous_queue.take());
            TEST_FANOUT_ERROR.with(|slot| *slot.borrow_mut() = self.previous_error.take());
            TEST_FANOUT_PREPARE_ERROR.with(|slot| *slot.borrow_mut() = self.previous_prepare_error.take());
            TEST_JACK_RESTORE_EVENTS.with(|events| {
                *events.borrow_mut() = std::mem::take(&mut self.previous_jack_events)
            });
            TEST_JACK_RESTORE_ERROR.with(|slot| *slot.borrow_mut() = self.previous_jack_error.take());
            TEST_TRANSPORT_ENABLED.with(|enabled| enabled.set(self.previous_transport));
            TEST_TRANSPORT_STARTS.with(|starts| starts.set(self.previous_starts));
            TEST_EVENTS.with(|events| *events.borrow_mut() = std::mem::take(&mut self.previous_events));
        }
    }

    struct FakeWriterOutcomeGuard {
        previous: std::collections::VecDeque<Option<String>>,
    }

    impl FakeWriterOutcomeGuard {
        /// Queue per-lane writer outcomes for one actual start path.
        fn sequence(outcomes: impl IntoIterator<Item = Option<&'static str>>) -> Self {
            let next = outcomes.into_iter().map(|outcome| outcome.map(str::to_owned)).collect();
            let previous = TEST_NEXT_WRITER_OUTCOMES.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), next));
            Self { previous }
        }
    }

    impl Drop for FakeWriterOutcomeGuard {
        fn drop(&mut self) {
            TEST_NEXT_WRITER_OUTCOMES.with(|slot| {
                *slot.borrow_mut() = std::mem::take(&mut self.previous)
            });
        }
    }

    fn feed_fake_sink_with_backpressure(
        sink: &mut CaptureFanoutSink,
        bytes: &[u8],
        stride: usize,
    ) {
        let mut offset = 0;
        while offset < bytes.len() {
            let free = sink
                .lanes
                .iter()
                .map(|lane| lane.producer.slots())
                .min()
                .unwrap_or(0);
            if free == 0 {
                std::thread::sleep(Duration::from_micros(200));
                continue;
            }
            let remaining = (bytes.len() - offset) / stride;
            let frames = free.min(remaining).max(1);
            let end = (offset + frames * stride).min(bytes.len());
            pulseaudio::RecordSink::write(sink, &bytes[offset..end]);
            offset = end;
        }
    }

    fn take_fake_fanout_sink() -> CaptureFanoutSink {
        TEST_FANOUT_QUEUE
            .with(|queue| queue.borrow_mut().as_mut().and_then(Vec::pop))
            .expect("fake fanout sink was not opened")
    }

    fn fake_capture_source(id: &str, label: &str, channels: usize) -> CaptureSource {
        CaptureSource {
            id: cpal::DeviceId::new(cpal::HostId::PulseAudio, id),
            label: label.into(),
            channels,
        }
    }

    struct ManualCapture {
        sink: CaptureFanoutSink,
        _done: std::sync::mpsc::Receiver<()>,
        clock: Arc<CaptureClock>,
        stop: Arc<AtomicBool>,
        paths: Vec<PathBuf>,
        track_ids: Vec<u64>,
        dropped: Vec<Arc<AtomicU64>>,
        workers: Vec<std::thread::JoinHandle<Result<FinalizedRecording, String>>>,
        previews: Vec<Arc<CapturePreview>>,
        armed_ns: u64,
    }

    impl ManualCapture {
        fn new(
            paths: &[PathBuf],
            targets: &[(u64, InputChannelMap)],
            physical_channels: usize,
            rate: u32,
            capacity: usize,
        ) -> Self {
            assert_eq!(paths.len(), targets.len());
            let clock = Arc::new(CaptureClock {
                generation: next_capture_generation(),
                ..CaptureClock::default()
            });
            let (done, done_rx) = std::sync::mpsc::sync_channel(1);
            let mut sink_lanes = Vec::new();
            let mut consumers = Vec::new();
            let mut dropped = Vec::new();
            for &(track_id, channels) in targets {
                let (producer, consumer) = rtrb::RingBuffer::new(capacity);
                let drop = Arc::new(AtomicU64::new(0));
                let peak = Arc::new(AtomicU32::new(0));
                sink_lanes.push(FanoutLane {
                    track_id,
                    selected_channels: channels.byte_offsets(),
                    producer,
                    monitor: Arc::new(RecordingMonitor::new()),
                    peak: Arc::clone(&peak),
                });
                consumers.push(FanoutLaneConsumer {
                    track_id,
                    channels,
                    consumer,
                    dropped: Arc::clone(&drop),
                    peak,
                });
                dropped.push(drop);
            }
            let stop = Arc::new(AtomicBool::new(false));
            let prepared = spawn_fanout_writers(consumers, &clock, paths, rate, &stop)
                .unwrap_or_else(|(error, _)| panic!("writers: {error}"));
            let armed_ns = arm_capture(&clock);
            let mut workers = Vec::new();
            let mut previews = Vec::new();
            for lane in prepared {
                workers.push(lane.worker);
                previews.push(lane.preview);
            }
            let sink = CaptureFanoutSink {
                timed_next_frame: None,
                physical_channels,
                lanes: sink_lanes,
                clock: Arc::clone(&clock),
                done,
            };
            Self {
                sink,
                _done: done_rx,
                clock,
                stop,
                paths: paths.to_vec(),
                track_ids: targets.iter().map(|&(track_id, _)| track_id).collect(),
                dropped,
                workers,
                previews,
                armed_ns,
            }
        }

        fn feed_blocks(&mut self, bytes: &[u8], blocks: &[usize], tail_bytes: usize) {
            let stride = self.sink.physical_channels * 4;
            let mut offset = 0;
            let mut block = 0;
            while offset + stride <= bytes.len() {
                let remaining = (bytes.len() - offset) / stride;
                let frames = blocks[block % blocks.len()].min(remaining);
                block += 1;
                let end = offset + frames * stride;
                let mut chunk = bytes[offset..end].to_vec();
                if end == bytes.len() && tail_bytes > 0 {
                    // Split trailing bytes must not become another frame.
                    chunk.extend(std::iter::repeat_n(0x5a_u8, tail_bytes));
                }
                CaptureSinkCore::write_at(&mut self.sink, &chunk, self.armed_ns);
                offset = end;
            }
        }

        fn install(self, studio: &mut Studio) {
            self.install_at(studio, 0, None);
        }

        fn install_test_stream(self, studio: &mut Studio) {
            self.install_at(studio, 0, Some(PinnedCaptureStream::Test));
        }

        fn install_at(
            self,
            studio: &mut Studio,
            start_frame: u64,
            input_stream: Option<PinnedCaptureStream>,
        ) {
            let ManualCapture {
                sink,
                _done,
                clock,
                stop,
                paths,
                track_ids,
                dropped,
                workers,
                previews,
                armed_ns,
            } = self;
            drop(sink);
            let mut paths = paths.into_iter();
            let mut track_ids = track_ids.into_iter();
            let mut dropped = dropped.into_iter();
            let mut workers = workers.into_iter();
            let mut previews = previews.into_iter();
            let primary_path = paths.next().unwrap();
            let primary_track = track_ids.next().unwrap();
            let primary_dropped = dropped.next().unwrap();
            let primary_worker = workers.next().unwrap();
            let primary_preview = previews.next().unwrap();
            let mut secondary = Vec::new();
            for (((worker, _preview), path), (drop, track_id)) in workers
                .zip(previews)
                .zip(paths)
                .zip(dropped.zip(track_ids))
            {
                secondary.push(SecondaryTake {
                    path,
                    track_id,
                    worker: Some(worker),
                    dropped: drop,
                    calibration: None,
                    output_delay_frames: 0,
                    arm_frame: start_frame,
                });
            }
            primary_preview.set_secondary(secondary);
            studio.recorder = Some(ActiveRecording {
                input_stream,
                #[cfg(feature = "native-pipewire")]
                native: None,
                tap: None,
                timing: None,
                stop,
                worker: Some(primary_worker),
                dropped: primary_dropped,
                path: primary_path,
                track_id: primary_track,
                start_frame,
                arm_frame: start_frame,
                armed_ns,
                clock,
                output_delay_frames: 0,
                calibration: None,
                preview: primary_preview,
                alignment: RecordingAlignment {
                    arm_frame: start_frame,
                    ..RecordingAlignment::default()
                },
                progress_frames: 0,
                progress_at: Instant::now(),
                passes: None,
            });
        }
    }

    fn two_armed_audio_studio(rate: u32, tag: &str) -> (Studio, TestTakeDir, Vec<CaptureSource>) {
        let take_dir = TestTakeDir::new(tag);
        let devices = vec![fake_capture_source("pulse-q01", "Q01 Interface", 2)];
        let mut studio = Studio::with_sample_rate(rate);
        studio.project = Project::new("Q01 capture", Tempo::from_bpm(120.0).unwrap());
        studio.project.metronome_enabled = false;
        studio.view = View::Arrangement;
        studio.playback_view = View::Arrangement;
        studio.next_id = 100;
        let mut first = Track::new(1, "Rhythm", TrackKind::Audio);
        first.armed = true;
        first.record_input_id = Some("pulse-q01".into());
        first.record_input = Some("Q01 Interface".into());
        first.record_input_channels = RecordInputChannels::Mono1;
        let mut second = Track::new(2, "Lead", TrackKind::Audio);
        second.armed = true;
        second.record_input_id = Some("pulse-q01".into());
        second.record_input = Some("Q01 Interface".into());
        second.record_input_channels = RecordInputChannels::Mono2;
        studio.project.tracks = vec![first, second];
        studio.selected_track = Some(2);
        studio.settings.preferred_sample_rate = Some(rate);
        studio.capture_devices = Some((Instant::now(), Ok(devices.clone())));
        studio.history = ProjectHistory::new(&studio.project);
        (studio, take_dir, devices)
    }

    fn write_test_stereo_wav(path: &Path, rate: u32, frames: usize) {
        let mut wav = hound::WavWriter::create(
            path,
            hound::WavSpec {
                channels: 2,
                sample_rate: rate,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for index in 0..frames {
            let left = 8_000_i16 + (index % 97) as i16;
            let right = -6_000_i16 - (index % 53) as i16;
            wav.write_sample(left).unwrap();
            wav.write_sample(right).unwrap();
        }
        wav.finalize().unwrap();
    }

    fn write_identifiable_stereo_wav(path: &Path, rate: u32, frames: usize) {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut wav = hound::WavWriter::create(path, spec).unwrap();
        for index in 0..frames {
            let value = (index as f32 + 1.0) / 1_000_000.0;
            wav.write_sample(value).unwrap();
            wav.write_sample(-value).unwrap();
        }
        wav.finalize().unwrap();
    }

    fn add_identifiable_streamed_clip(
        studio: &mut Studio,
        dir: &Path,
        rate: u32,
        name: &str,
        frames: usize,
    ) -> PathBuf {
        let source = dir.join(name);
        write_identifiable_stereo_wav(&source, rate, frames);
        let cache = dir.join(format!("{name}-identifiable-cache"));
        studio.media_loader = MediaLoader::new(cache, true).with_resident_threshold(0);
        studio.decode_cached(&source).unwrap();
        assert!(matches!(
            studio.media[&source].asset.as_ref(),
            AudioAsset::Streamed(_)
        ));
        let clip = Clip {
            id: 90,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(frames_to_ticks(frames as u64, rate, 120.0)),
            kind: ClipKind::Audio(AudioClip::new(source.clone())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let mut track = Track::new(3, "Identifiable streamed", TrackKind::Audio);
        track.clips.push(clip);
        studio.project.tracks.push(track);
        studio.history = ProjectHistory::new(&studio.project);
        source
    }

    fn identifiable_frame(sample: f32) -> Option<u64> {
        if sample <= 0.0 {
            return None;
        }
        let index = (sample * 1_000_000.0).round() as i64 - 1;
        (index >= 0).then_some(index as u64)
    }

    #[allow(clippy::too_many_arguments)]
    fn add_streamed_test_clip(
        studio: &mut Studio,
        dir: &Path,
        rate: u32,
        name: &str,
        frames: usize,
        start_ticks: i64,
        duration_ticks: i64,
        warp: Option<daw_core::WarpSettings>,
    ) -> PathBuf {
        let source = dir.join(name);
        write_test_stereo_wav(&source, rate, frames);
        let cache = dir.join(format!("{name}-cache"));
        studio.media_loader = MediaLoader::new(cache, true).with_resident_threshold(0);
        studio.decode_cached(&source).unwrap();
        assert!(matches!(
            studio.media[&source].asset.as_ref(),
            AudioAsset::Streamed(_)
        ));
        let mut audio = AudioClip::new(source.clone());
        audio.warp = warp;
        let clip = Clip {
            id: 90,
            start: MusicalTime::from_ticks(start_ticks),
            duration: MusicalTime::from_ticks(duration_ticks),
            kind: ClipKind::Audio(audio),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let mut track = Track::new(3, "Streamed", TrackKind::Audio);
        track.clips.push(clip);
        studio.project.tracks.push(track);
        studio.history = ProjectHistory::new(&studio.project);
        source
    }

    fn resident_publication_studio(
        rate: u32,
        tag: &str,
    ) -> (Studio, TestTakeDir, Vec<CaptureSource>, PathBuf, fs::File) {
        let (mut studio, dir, devices) = two_armed_audio_studio(rate, tag);
        let source = dir.dir.join("resident-source.wav");
        write_test_stereo_wav(&source, rate, 160_000);
        let cache = dir.dir.join("publication-demote-cache");
        studio.media_loader = MediaLoader::new(cache.clone(), true);
        studio.decode_cached(&source).unwrap();
        assert!(matches!(studio.media[&source].asset.as_ref(), AudioAsset::Resident(_)));
        let mut media_track = Track::new(3, "Resident", TrackKind::Audio);
        media_track.clips.push(Clip {
            id: 90,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Audio(AudioClip::new(source.clone())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks.push(media_track);
        studio.history = ProjectHistory::new(&studio.project);
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.settings.media_budget_mb = 1;
        let lock_path = fs::read_dir(&cache)
            .unwrap()
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                (path.extension().and_then(|ext| ext.to_str()) == Some("lock")).then_some(path)
            })
            .next()
            .expect("resident media created a cache lock");
        let held = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        held.lock().unwrap();
        (studio, dir, devices, source, held)
    }

    fn prepare_blocked_queued_publication(
        studio: &mut Studio,
        rate: u32,
        stop_before_queue: bool,
    ) -> FakeFanoutGuard {
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playback_view = View::Arrangement;
        studio.playing = true;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, 128);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        if stop_before_queue {
            studio.stop_playback();
            assert!(studio.recorder_is_finalizing());
            studio.toggle_recording();
        } else {
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            studio.toggle_recording();
        }
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "publication finalization blocked UI: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "queued publication finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.pending_queued_resume.is_some());
        assert!(studio.publication_rebuild_job.is_some());
        std::thread::sleep(Duration::from_millis(30));
        let started = Instant::now();
        studio.poll_publication_live_rebuild();
        assert!(
            started.elapsed() < Duration::from_millis(150),
            "contended publication blocked UI: {:?}",
            started.elapsed()
        );
        assert!(studio.publication_rebuild_job.is_some());
        assert!(studio.pending_queued_resume.is_some());
        fanout
    }

    fn add_missing_audio_clip(studio: &mut Studio, source: &Path) {
        let clip = Clip {
            id: 91,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Audio(AudioClip::new(source.to_path_buf())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let mut track = Track::new(3, "Restored", TrackKind::Audio);
        track.clips.push(clip);
        studio.project.tracks.push(track);
        studio.history = ProjectHistory::new(&studio.project);
    }

    fn test_warp_ratio_settings() -> daw_core::WarpSettings {
        daw_core::WarpSettings {
            mode: daw_core::WarpMode::Tonal,
            follow_tempo: false,
            source_bpm: None,
            stretch_ratio: Some(1.25),
            pitch_semitones: 2.0,
            fine_cents: 0.0,
            formant_preserve: false,
            map: None,
            engine_rev: daw_core::WARP_ENGINE_REV,
        }
    }

    fn streamed_test_placements(path: &Path) -> Vec<u64> {
        TEST_STREAMED_PREP_PLACEMENTS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .filter(|(target, _)| target == path)
            .map(|(_, placement)| *placement)
            .collect()
    }

    fn clear_streamed_test_placements(path: &Path) {
        TEST_STREAMED_PREP_PLACEMENTS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .retain(|(target, _)| target != path);
    }

    fn streamed_test_playheads(path: &Path) -> Vec<u64> {
        TEST_STREAMED_PREP_PLAYHEADS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .filter(|(target, _)| target == path)
            .map(|(_, playhead)| *playhead)
            .collect()
    }

    fn clear_streamed_test_playheads(path: &Path) {
        TEST_STREAMED_PREP_PLAYHEADS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .retain(|(target, _)| target != path);
    }

    fn warped_prep_calls(path: &Path) -> usize {
        TEST_WARPED_PREP_CALLS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .filter(|target| target.as_path() == path)
            .count()
    }

    struct ForceMidiConnectionGuard {
        previous: bool,
    }

    impl ForceMidiConnectionGuard {
        fn enable() -> Self {
            let previous =
                TEST_FORCE_MIDI_CONNECTION.with(|forced| forced.replace(true));
            Self { previous }
        }
    }

    impl Drop for ForceMidiConnectionGuard {
        fn drop(&mut self) {
            TEST_FORCE_MIDI_CONNECTION.with(|forced| forced.set(self.previous));
        }
    }

    fn test_pulse_stream() -> (PinnedCaptureStream, std::sync::mpsc::SyncSender<()>) {
        let (socket, _peer) = UnixStream::pair().unwrap();
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        // The socket shutdown is what retires the simulated callback owner;
        // the peer end is not needed once the pair exists.
        drop(_peer);
        (
            PinnedCaptureStream::Pulse {
                _stream: PulseCaptureStream {
                    socket,
                    callback_done: receiver,
                    shutdown_started: false,
                    callback_retired: false,
                },
            },
            sender,
        )
    }

    struct RejectLiveSwapGuard {
        previous: bool,
    }

    impl RejectLiveSwapGuard {
        fn enable() -> Self {
            let previous = TEST_REJECT_LIVE_SWAP.with(|reject| reject.replace(true));
            Self { previous }
        }
    }

    impl Drop for RejectLiveSwapGuard {
        fn drop(&mut self) {
            TEST_REJECT_LIVE_SWAP.with(|reject| reject.set(self.previous));
        }
    }

    struct RejectHandoverStopGuard {
        previous: bool,
    }

    impl RejectHandoverStopGuard {
        fn enable() -> Self {
            let previous = TEST_REJECT_HANDOVER_STOP.with(|reject| reject.replace(true));
            Self { previous }
        }
    }

    impl Drop for RejectHandoverStopGuard {
        fn drop(&mut self) {
            TEST_REJECT_HANDOVER_STOP.with(|reject| reject.set(self.previous));
        }
    }

    struct HandoverAckTimeoutGuard {
        previous: u64,
    }

    impl HandoverAckTimeoutGuard {
        fn enable(ms: u64) -> Self {
            let previous = TEST_HANDOVER_ACK_TIMEOUT_MS.with(|timeout| timeout.replace(ms));
            Self { previous }
        }
    }

    impl Drop for HandoverAckTimeoutGuard {
        fn drop(&mut self) {
            TEST_HANDOVER_ACK_TIMEOUT_MS.with(|timeout| timeout.set(self.previous));
        }
    }

    struct ForcedDriverRateGuard {
        previous: Option<u32>,
    }

    impl ForcedDriverRateGuard {
        fn enable(rate: u32) -> Self {
            let previous = TEST_FORCED_DRIVER_RATE.with(|slot| slot.replace(Some(rate)));
            Self { previous }
        }
    }

    impl Drop for ForcedDriverRateGuard {
        fn drop(&mut self) {
            TEST_FORCED_DRIVER_RATE.with(|slot| slot.set(self.previous));
        }
    }

    fn read_mono_bits(path: &Path, rate: u32) -> Vec<u32> {
        let mut wav = hound::WavReader::open(path).unwrap();
        let spec = wav.spec();
        assert_eq!(spec.channels, 1);
        assert_eq!(spec.sample_rate, rate);
        assert_eq!(spec.bits_per_sample, 32);
        assert_eq!(spec.sample_format, hound::SampleFormat::Float);
        wav.samples::<f32>()
            .map(|sample| sample.unwrap().to_bits())
            .collect()
    }

    fn assert_lane_bits(actual: &[u32], expected: &[f32]) {
        assert_eq!(actual.len(), expected.len());
        for (index, (actual_bits, expected_sample)) in actual.iter().zip(expected).enumerate() {
            assert_eq!(
                *actual_bits,
                expected_sample.to_bits(),
                "sample {index} differs"
            );
        }
    }

    #[test]
    fn private_two_source_capture_matches_exact_fixture_lanes_and_one_history_entry() {
        let rate = 48_000_u32;
        let frames = 8 * rate as usize; // four bars at 120 bpm, 4/4
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "two-source-exact");
        let paths = vec![
            next_take_path(1).unwrap(),
            next_take_path(2).unwrap(),
        ];
        assert_ne!(paths[0], paths[1]);
        let mut manual = ManualCapture::new(
            &paths,
            &[(1, InputChannelMap::Mono(0)), (2, InputChannelMap::Mono(1))],
            2,
            rate,
            frames + 64,
        );
        let (left, right, bytes) = fixture_bytes(rate, 1, frames);
        // Odd block splits plus a trailing partial frame: only whole frames
        // enter either lane and every accepted frame is kept exactly once.
        manual.feed_blocks(&bytes, &[128, 1, 257, 128, 512, 3], 3);
        assert_eq!(manual.clock.committed_frames(), frames as u64);
        assert!(manual.dropped.iter().all(|drop| drop.load(Ordering::Acquire) == 0));
        manual.install(&mut studio);
        studio.finish_recording();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.recorder.is_none());
        assert!(studio.project.tracks.iter().all(|track| track.armed));
        let expected_ticks = frames_to_ticks(frames as u64, rate, 120.0);
        let mut clips = Vec::new();
        for (index, track_id) in [1_u64, 2_u64].into_iter().enumerate() {
            let track = studio.project.tracks.iter().find(|track| track.id == track_id).unwrap();
            assert_eq!(track.clips.len(), 1);
            let clip = &track.clips[0];
            let ClipKind::Audio(audio) = &clip.kind else { panic!("expected audio take") };
            assert_eq!(audio.source, paths[index]);
            assert_eq!(clip.start.ticks(), 0);
            assert_eq!(clip.duration.ticks(), expected_ticks);
            assert_eq!(audio.placement_offset_ns, 0);
            assert_eq!(audio.source_offset_frames, 0);
            assert!(!partial_path(&paths[index]).exists());
            clips.push(clip.clone());
        }
        let left_bits = read_mono_bits(&paths[0], rate);
        let right_bits = read_mono_bits(&paths[1], rate);
        assert_eq!(left_bits.len(), frames);
        assert_eq!(right_bits.len(), frames);
        assert_eq!(left_bits[0], left[0].to_bits());
        assert_eq!(left_bits[257], left[257].to_bits());
        assert_eq!(right_bits[0], right[0].to_bits());
        assert_eq!(right_bits[257], right[257].to_bits());
        assert_eq!(left_bits.last().copied(), left.last().map(|value| value.to_bits()));
        assert_eq!(right_bits.last().copied(), right.last().map(|value| value.to_bits()));
        assert_ne!(left_bits, right_bits);
        assert_ne!(fs::read(&paths[0]).unwrap(), fs::read(&paths[1]).unwrap());

        // One atomic history entry adds both clips; undo removes both and
        // redo restores the same media paths.
        assert_eq!(studio.history.undo_len(), 1);
        studio.history_step(false);
        assert!(studio.project.tracks.iter().all(|track| track.clips.is_empty()));
        studio.history_step(true);
        for track_id in [1_u64, 2_u64] {
            let track = studio.project.tracks.iter().find(|track| track.id == track_id).unwrap();
            assert_eq!(track.clips.len(), 1);
            assert_eq!(track.clips[0].id, clips[(track_id - 1) as usize].id);
            let ClipKind::Audio(audio) = &track.clips[0].kind else { panic!("audio") };
            assert_eq!(audio.source, paths[(track_id - 1) as usize]);
        }
        assert!(studio.media.contains_key(&paths[0]));
        assert!(studio.media.contains_key(&paths[1]));
    }

    #[test]
    fn second_pass_preserves_previous_layers_and_undo_redo_keeps_media() {
        let rate = 48_000_u32;
        let frames = 8 * rate as usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "two-pass");
        let targets = [(1_u64, InputChannelMap::Mono(0)), (2_u64, InputChannelMap::Mono(1))];
        let mut saved: Vec<(Vec<PathBuf>, Vec<Vec<u32>>)> = Vec::new();
        for take in 1..=2_u64 {
            studio.selected_track = Some(if take == 1 { 2 } else { 1 });
            let paths = vec![next_take_path(1).unwrap(), next_take_path(2).unwrap()];
            assert!(saved.iter().all(|(previous, _)| !previous.contains(&paths[0]) && !previous.contains(&paths[1])));
            let mut manual = ManualCapture::new(&paths, &targets, 2, rate, frames + 64);
            let (left, right, bytes) = fixture_bytes(rate, take, frames);
            manual.feed_blocks(&bytes, &[512, 257], 0);
            manual.install(&mut studio);
            let before = studio.history.undo_len();
            studio.finish_recording();
            assert!(studio.error.is_none(), "take {take}: {:?}", studio.error);
            assert_eq!(studio.history.undo_len(), before + 1);
            let lane_bits: Vec<Vec<u32>> = paths.iter().map(|path| read_mono_bits(path, rate)).collect();
            assert_lane_bits(&lane_bits[0], &left);
            assert_lane_bits(&lane_bits[1], &right);
            saved.push((paths, lane_bits));
            for track_id in [1_u64, 2_u64] {
                let track = studio.project.tracks.iter().find(|track| track.id == track_id).unwrap();
                assert_eq!(track.clips.len() as u64, take);
                assert!(track.armed, "stop leaves every track armed for the next pass");
            }
            assert!(studio.project.tracks.iter().all(|track| track.clips.len() as u64 == take));
        }
        // Undo removes only the second pass, redo restores it from the same
        // already-published media.
        let second_clips: Vec<_> = studio.project.tracks.iter().map(|track| track.clips[1].clone()).collect();
        studio.history_step(false);
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 1);
            let ClipKind::Audio(audio) = &track.clips[0].kind else { panic!("audio") };
            assert_eq!(audio.source, saved[0].0[track.id as usize - 1]);
        }
        studio.history_step(true);
        for (track, expected) in studio.project.tracks.iter().zip(&second_clips) {
            assert_eq!(track.clips.len(), 2);
            assert_eq!(&track.clips[1], expected);
        }
        // The earlier media bytes were never rewritten by the later pass.
        for (paths, lane_bits) in &saved {
            for (index, path) in paths.iter().enumerate() {
                assert_eq!(read_mono_bits(path, rate), lane_bits[index]);
            }
        }
        let saved_json = daw_core::project_to_json(&studio.project, true).unwrap();
        let reopened = load_project_bytes(&saved_json).unwrap();
        assert_eq!(reopened.project.tracks, studio.project.tracks);
    }

    #[test]
    fn saved_input_calibration_check_uses_applicable_current_route_not_history() {
        let (_studio, _dir, devices) = two_armed_audio_studio(48_000, "cal-route");
        let source = &devices[0];
        let key_for = |output: &str, rate: u32, buffer: u32| {
            serde_json::json!([
                source.id.to_string(),
                InputChannelMap::Mono(0).label(),
                output,
                rate,
                buffer,
                serde_json::Value::Null,
            ])
            .to_string()
        };
        let mut settings = AppSettings::default();
        settings.input_calibrations.insert(
            key_for("output-device", 48_000, 512),
            InputCalibration {
                measured: Some(7),
                ..InputCalibration::default()
            },
        );
        let info = daw_engine::DriverInfo {
            backend: "PulseAudio".into(),
            device: "Output".into(),
            device_id: "output-device".into(),
            sample_rate: 48_000,
            channels: 2,
            physical_output_channels: 2,
            requested_fixed_buffer_frames: None,
            buffer_selection: daw_engine::driver::BufferSelection::ServerManaged,
            negotiated_buffer_frames: None,
            jack_buffer_frames_at_open: None,
            jack_route: None,
            rt_scheduling: daw_engine::realtime::PriorityStatus::Unavailable,
            render_workers: 0,
        };
        assert_eq!(
            input_offset_for_output(
                &settings,
                source,
                InputChannelMap::Mono(0),
                &info,
                0,
                512,
            ),
            Some(7)
        );
        for (output, rate, buffer) in [
            ("output-device", 44_100, 512),
            ("other-output", 48_000, 512),
            ("output-device", 48_000, 256),
        ] {
            let mut historical = AppSettings::default();
            historical
                .input_calibrations
                .insert(key_for(output, rate, buffer), InputCalibration {
                    measured: Some(7),
                    ..InputCalibration::default()
                });
            assert_eq!(
                input_offset_for_output(
                    &historical,
                    source,
                    InputChannelMap::Mono(0),
                    &info,
                    0,
                    512,
                ),
                None
            );
        }
        // The shared timing gate compares every armed channel map against
        // the acquired output. Unlike the removed preflight key parser, an
        // unrelated historical route does not block capture, while differing
        // applicable offsets on this output are refused.
        let mut unrelated = AppSettings::default();
        unrelated.input_calibrations.insert(
            key_for("other-output", 44_100, 512),
            InputCalibration {
                measured: Some(7),
                ..InputCalibration::default()
            },
        );
        assert_eq!(
            shared_input_calibration_offset(
                &settings,
                source,
                InputChannelMap::Mono(0),
                &[InputChannelMap::Mono(0)],
                &info,
                0,
                512,
                false,
            ),
            Ok(Some(7))
        );
        assert!(
            shared_input_calibration_offset(
                &settings,
                source,
                InputChannelMap::Mono(0),
                &[InputChannelMap::Mono(0), InputChannelMap::Mono(1)],
                &info,
                0,
                512,
                false,
            )
            .is_err()
        );
        assert_eq!(
            shared_input_calibration_offset(
                &unrelated,
                source,
                InputChannelMap::Mono(0),
                &[InputChannelMap::Mono(0), InputChannelMap::Mono(1)],
                &info,
                0,
                512,
                false,
            ),
            Ok(None)
        );
        assert_eq!(
            shared_input_calibration_offset(
                &settings,
                source,
                InputChannelMap::Mono(0),
                &[InputChannelMap::Mono(0)],
                &info,
                0,
                512,
                true,
            ),
            Ok(None)
        );
    }

    #[test]
    fn shared_capture_preflight_refuses_mixed_frozen_limit_and_different_interfaces() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "preflight");
        studio.project.tracks[0].record_input = Some("Q01 Interface".into());
        assert_eq!(armed_audio_track_ids(&studio.project), vec![1, 2]);
        // Selecting another track never changes the armed set.
        studio.selected_track = None;
        assert_eq!(armed_audio_track_ids(&studio.project), vec![1, 2]);
        studio.selected_track = Some(2);
        let plans = studio.plan_capture_targets(&[1, 2]).unwrap();
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].channels, InputChannelMap::Mono(0));
        assert_eq!(plans[1].channels, InputChannelMap::Mono(1));
        assert_eq!(plans[0].source.id, plans[1].source.id);

        let before = studio.project.clone();
        // Different hardware clocks are refused before any stream or file.
        studio.project.tracks[1].record_input_id = Some("pulse-other".into());
        studio.capture_devices = Some((
            Instant::now(),
            Ok(vec![
                fake_capture_source("pulse-q01", "Q01 Interface", 2),
                fake_capture_source("pulse-other", "Other Interface", 2),
            ]),
        ));
        studio.start_multi_audio_take(vec![1, 2]);
        assert!(studio.recorder.is_none());
        assert!(studio
            .error
            .as_deref()
            .is_some_and(|error| error.contains("choose inputs on one interface")));
        studio.project = before.clone();

        // A frozen armed target blocks the whole pass, not just that lane.
        studio.project.tracks[1].record_input_id = Some("pulse-q01".into());
        studio.project.tracks[1].frozen = Some(daw_core::FrozenRender {
            path: "unused.wav".into(),
            frames: 1,
        });
        studio.start_multi_audio_take(vec![1, 2]);
        assert!(studio.recorder.is_none());
        assert!(studio.error.as_deref().is_some_and(|error| error.contains("unfreeze")));
        studio.project.tracks[1].frozen = None;

        // Mixed input-tap and live-input armed destinations are explained.
        studio.project.tracks[1].input_tap = Some(AudioInputTap::Master);
        studio.start_multi_audio_take(vec![1, 2]);
        assert!(studio.recorder.is_none());
        assert!(studio.error.as_deref().is_some_and(|error| error.contains("input tap")));
        studio.project.tracks[1].input_tap = None;

        // Clip capacity counts every armed destination before starting.
        let template = Clip {
            id: 500,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Audio(AudioClip::new(PathBuf::from("/tmp/unused.wav"))),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        studio.project.tracks[0].clips = (0..MAX_CLIPS - 1)
            .map(|index| Clip { id: 1000 + index as u64, ..template.clone() })
            .collect();
        studio.error = None;
        studio.start_multi_audio_take(vec![1, 2]);
        assert!(studio.recorder.is_none());
        assert!(studio.error.as_deref().is_some_and(|error| error.contains("free 1 arrangement clip slot")));
    }

    #[test]
    fn queued_record_during_finalization_cancels_on_escape_and_stop_then_resumes() {
        let rate = 48_000_u32;
        let frames = 1024_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "queued-cancel");
        let _fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = true;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        assert!(!studio.recorder_is_finalizing());
        let mut sink = take_fake_fanout_sink();
        let (_left, _right, bytes) = fixture_bytes(rate, 1, frames);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        assert!(studio.status.contains("finishing"));
        // Immediate Record while the finalizer drains retains one intent.
        studio.toggle_recording();
        let queued = studio
            .recorder
            .as_ref()
            .unwrap()
            .preview
            .control
            .lock()
            .unwrap()
            .queued
            .clone()
            .expect("record queued intent");
        assert_eq!(queued.targets.len(), 2);
        assert!(studio.status.contains("record queued"));
        studio.toggle_recording();
        let again = studio
            .recorder
            .as_ref()
            .unwrap()
            .preview
            .control
            .lock()
            .unwrap()
            .queued
            .clone()
            .unwrap();
        assert_eq!(again.cursor_frame, queued.cursor_frame);
        assert_eq!(again.targets.len(), 2);
        // Escape cancels the queued intent without touching the finalizing take.
        let ctx = eg_test_context();
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| studio.poll_track_input(ctx),
        );
        assert!(!studio
            .recorder
            .as_ref()
            .unwrap()
            .preview
            .has_queued());
        assert!(studio.status.contains("queued recording canceled"));
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(
            studio.pending_queued_resume.is_none(),
            "Escape left a pending queued intent"
        );
        assert!(
            !studio
                .recorder
                .as_ref()
                .is_some_and(|recording| recording.preview.has_queued()),
            "Escape left an active queued intent"
        );
        assert!(
            studio.publication_refresh_pending.is_some(),
            "first pass did not retain a playback refresh"
        );
        assert!(
            studio.deferred_publication_refresh.is_some()
                || studio.publication_rebuild_job.is_some(),
            "first pass did not defer playback reacquisition"
        );
        assert!(
            TEST_TRANSPORT_ENABLED.with(|enabled| enabled.get()),
            "test fixture must explicitly model an active synthetic transport"
        );
        for track_id in [1_u64, 2_u64] {
            let track = studio.project.tracks.iter().find(|track| track.id == track_id).unwrap();
            assert_eq!(track.clips.len(), 1, "escape must not start a second take");
        }

        // A second pass queued during finalization is discarded by Stop.
        studio.toggle_recording();
        assert!(
            studio.recorder.is_some(),
            "second explicit recording failed: {:?} {}",
            studio.error,
            studio.status
        );
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 2, frames);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        studio.finish_recording();
        assert!(!studio.recorder.as_ref().unwrap().preview.has_queued());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "stop finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        for track_id in [1_u64, 2_u64] {
            let track = studio.project.tracks.iter().find(|track| track.id == track_id).unwrap();
            assert_eq!(track.clips.len(), 2, "stop cancels the queued take but keeps the pass");
        }
    }

    #[test]
    fn queued_record_revalidation_cancel_prevents_automatic_take_after_context_change() {
        let rate = 48_000_u32;
        let frames = 1024_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "queued-revalidate");
        let _fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = true;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, frames);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        studio.toggle_recording();
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        // Context changes while the take finalizes: disarming a target must
        // cancel the queued intent instead of starting a one-track surprise.
        studio.project.track_mut(2).unwrap().armed = false;
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.as_deref().is_some_and(|error| error.contains("queued recording canceled")));
        assert!(studio.status.contains("queued recording canceled"));
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        assert_eq!(studio.project.tracks[1].clips.len(), 1);
        for track_id in [1_u64, 2_u64] {
            let track = studio.project.tracks.iter().find(|track| track.id == track_id).unwrap();
            let ClipKind::Audio(audio) = &track.clips[0].kind else { panic!("audio") };
            assert!(audio.source.exists());
        }
    }

    #[test]
    fn queued_recording_cancels_after_project_or_track_identity_change() {
        let rate = 48_000_u32;
        let frames = 256_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "queued-identity");
        let _fanout = FakeFanoutGuard::enable().enable_transport();
        for (phase, expected_error) in [
            ("project", "the project changed"),
            ("track", "changed from 'Rhythm' to 'Renamed Rhythm'"),
        ] {
            studio.playing = false;
            studio.playhead_frame = 0;
            studio.error = None;
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "{phase}: {:?}", studio.error);
            let mut sink = take_fake_fanout_sink();
            let (_, _, bytes) = fixture_bytes(rate, if phase == "project" { 1 } else { 2 }, frames);
            pulseaudio::RecordSink::write(&mut sink, &bytes);
            drop(sink);
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing(), "{phase}");
            studio.toggle_recording();
            assert!(
                studio.recorder.as_ref().unwrap().preview.has_queued(),
                "{phase}"
            );
            match phase {
                "project" => studio.project.name = "Renamed project".into(),
                _ => studio.project.track_mut(1).unwrap().name = "Renamed Rhythm".into(),
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some() {
                studio.poll_recording_input();
                assert!(Instant::now() < deadline, "{phase}: finalization timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            let error = studio.error.clone().expect("queued identity change must cancel");
            assert!(error.contains("queued recording canceled"), "{phase}: {error}");
            assert!(error.contains(expected_error), "{phase}: {error}");
            let expected_clips = if phase == "project" { 1 } else { 2 };
            for track in &studio.project.tracks {
                assert_eq!(track.clips.len(), expected_clips, "{phase}: queued take started");
            }
            assert!(studio.error.is_some());
        }
    }

    #[test]
    fn ten_rapid_two_source_passes_queue_then_match_all_fixture_lanes() {
        let rate = 48_000_u32;
        let frames = 8 * rate as usize;
        let (mut studio, dir, _devices) = two_armed_audio_studio(rate, "ten-rapid");
        let _fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = true;
        let mut expected = Vec::new();
        for take in 1..=10_u64 {
            if take == 1 {
                studio.toggle_recording();
            }
            assert!(
                studio.recorder.is_some() && !studio.recorder_is_finalizing(),
                "take {take} active: {:?} {}",
                studio.error,
                studio.status
            );
            assert!(studio.error.is_none(), "take {take}: {:?}", studio.error);
            let (left, right, bytes) = fixture_bytes(rate, take, frames);
            let mut sink = take_fake_fanout_sink();
            feed_fake_sink_with_backpressure(&mut sink, &bytes, 8);
            drop(sink);
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing(), "take {take} stop");
            if take < 10 {
                studio.toggle_recording();
                assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
                assert!(studio.status.contains("record queued"));
                let deadline = Instant::now() + Duration::from_secs(10);
                while studio.recorder_is_finalizing() || studio.recorder.is_none() {
                    studio.poll_recording_input();
                    assert!(
                        Instant::now() < deadline,
                        "take {take} queued start timed out: {:?} {}",
                        studio.error,
                        studio.status
                    );
                    std::thread::sleep(Duration::from_millis(1));
                }
            } else {
                let deadline = Instant::now() + Duration::from_secs(10);
                while studio.recorder.is_some() {
                    studio.poll_recording_input();
                    assert!(Instant::now() < deadline, "final take timed out");
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert!(studio.error.is_none(), "{:?}", studio.error);
            }
            expected.push((left, right));
        }
        let mut all_paths = std::collections::HashSet::new();
        for (track_index, track) in studio.project.tracks.iter().enumerate() {
            assert_eq!(track.clips.len(), 10);
            assert!(track.armed);
            for (take_index, clip) in track.clips.iter().enumerate() {
                let ClipKind::Audio(audio) = &clip.kind else { panic!("audio take") };
                assert!(all_paths.insert(audio.source.clone()), "duplicate take path");
                let bits = read_mono_bits(&audio.source, rate);
                assert_eq!(bits.len(), frames);
                let expected_lane = if track_index == 0 {
                    &expected[take_index].0
                } else {
                    &expected[take_index].1
                };
                assert_eq!(bits[0], expected_lane[0].to_bits());
                assert_eq!(bits[frames - 1], expected_lane[frames - 1].to_bits());
                assert_eq!(bits[257], expected_lane[257].to_bits());
            }
        }
        assert_eq!(all_paths.len(), 20);
        let entries: Vec<_> = fs::read_dir(&dir.dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(entries.iter().all(|name| name.ends_with(".wav")), "{entries:?}");
        assert_eq!(entries.len(), 20, "{entries:?}");
        drop(studio);
    }

    #[test]
    fn late_group_publication_failure_is_atomic_and_preserves_history_and_media() {
        let rate = 48_000_u32;
        let frames = 512_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "salvage");
        // Both tracks already contain a prior clip from an earlier pass.
        for track in &mut studio.project.tracks {
            track.clips.push(Clip {
                id: 40 + track.id,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
                kind: ClipKind::Audio(AudioClip::new(PathBuf::from(format!(
                    "/tmp/prior-{}.wav",
                    track.id
                )))),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            });
        }
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
        let history_before = studio.history.undo_len();
        let project_before = studio.project.clone();
        let paths = vec![next_take_path(1).unwrap(), next_take_path(2).unwrap()];
        // Occupy the second final path after its partial can still be claimed.
        // The complete destination set must be checked before any clip commit.
        fs::write(&paths[1], b"preexisting final take").unwrap();
        let mut manual = ManualCapture::new(
            &paths,
            &[(1, InputChannelMap::Mono(0)), (2, InputChannelMap::Mono(1))],
            2,
            rate,
            frames + 64,
        );
        let (left, _right, bytes) = fixture_bytes(rate, 1, frames);
        manual.feed_blocks(&bytes, &[128, 129], 0);
        manual.install(&mut studio);
        studio.finish_recording();
        let error = studio.error.clone().expect("failed lane must be reported");
        assert!(error.contains("'Lead'"), "{error}");
        assert!(error.contains("destination already exists"), "{error}");
        assert!(error.contains("Recovery media"), "{error}");
        assert!(studio.status.contains("not added"), "{}", studio.status);
        // The project edit is atomic: neither lane's clip was inserted and
        // existing song plus History remain byte-identical.
        assert_eq!(studio.project, project_before);
        assert_eq!(studio.history.undo_len(), history_before);
        for track_id in [1_u64, 2_u64] {
            let track = studio.project.tracks.iter().find(|track| track.id == track_id).unwrap();
            assert_eq!(track.clips.len(), 1);
            assert_eq!(track.clips[0].id, 40 + track_id);
        }
        // The valid primary lane survives as explicit recovery media, not a
        // silently inserted project clip.
        let saved = read_mono_bits(&paths[0], rate);
        assert_eq!(saved.len(), frames);
        assert_eq!(saved[0], left[0].to_bits());
        // The collided lane keeps its partial and never overwrote the occupant.
        assert!(partial_path(&paths[1]).exists());
        assert_eq!(fs::read(&paths[1]).unwrap(), b"preexisting final take");
    }

    #[test]
    fn single_track_async_finalization_cancels_escape_and_publishes_once() {
        let rate = 48_000_u32;
        let frames = 1024_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "single-async");
        studio.project.track_mut(2).unwrap().armed = false;
        let paths = vec![next_take_path(1).unwrap()];
        let mut manual = ManualCapture::new(
            &paths,
            &[(1, InputChannelMap::Mono(0))],
            2,
            rate,
            frames + 64,
        );
        let (left, _right, bytes) = fixture_bytes(rate, 1, frames);
        manual.feed_blocks(&bytes, &[257], 0);
        manual.install_test_stream(&mut studio);
        assert!(studio.begin_finalize_recording_async());
        assert!(studio.recorder_is_finalizing());
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        assert!(studio.status.contains("record queued"));
        let ctx = eg_test_context();
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| studio.poll_track_input(ctx),
        );
        assert!(!studio.recorder.as_ref().unwrap().preview.has_queued());
        assert!(studio.status.contains("queued recording canceled"));
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "single async finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let first = studio.project.tracks.iter().find(|track| track.id == 1).unwrap();
        assert_eq!(first.clips.len(), 1);
        let second = studio.project.tracks.iter().find(|track| track.id == 2).unwrap();
        assert_eq!(second.clips.len(), 0);
        let saved = read_mono_bits(&paths[0], rate);
        assert_eq!(saved.len(), frames);
        assert_eq!(saved[0], left[0].to_bits());
        assert_eq!(saved[frames - 1], left[frames - 1].to_bits());
    }

    #[test]
    fn group_writer_start_failure_cleans_every_partial_and_starts_none() {
        let dir = std::env::temp_dir().join(format!(
            "rusty-q01-writer-start-failure-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let valid = dir.join("first.wav");
        let invalid = dir.join("missing-parent").join("second.wav");
        let clock = Arc::new(CaptureClock {
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        let mut lanes = Vec::new();
        let mut producers = Vec::new();
        for track_id in [1_u64, 2] {
            let (producer, consumer) = rtrb::RingBuffer::new(16);
            producers.push(producer);
            lanes.push(FanoutLaneConsumer {
                track_id,
                channels: InputChannelMap::Mono(0),
                consumer,
                dropped: Arc::new(AtomicU64::new(0)),
                peak: Arc::new(AtomicU32::new(0)),
            });
        }
        let input = FanoutCaptureInput {
            stream: None,
            ready: None,
            lanes,
            clock,
        };
        let error = input
            .prepare_takes(&[valid.clone(), invalid.clone()], 48_000)
            .err()
            .expect("second lane writer should fail");
        drop(producers);
        assert!(error.contains("missing-parent") || error.contains("create recording"), "{error}");
        assert!(!valid.exists(), "no complete take may appear on failed start");
        assert!(!partial_path(&valid).exists(), "claimed partial must be cleaned");
        assert!(!invalid.exists());
        assert!(!partial_path(&invalid).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    fn track_peak(studio: &Studio, track_id: u64) -> f32 {
        match studio.track_input_status(track_id) {
            TrackInputStatus::Ready { peak } => peak,
            _ => panic!("track {track_id} input is not ready"),
        }
    }

    fn constant_stereo_bytes(frames: usize, left: f32, right: f32) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(frames * 8);
        for _ in 0..frames {
            bytes.extend_from_slice(&left.to_le_bytes());
            bytes.extend_from_slice(&right.to_le_bytes());
        }
        bytes
    }

    fn fake_capture_input() -> CaptureInput {
        let (_producer, consumer) = rtrb::RingBuffer::<StereoFrame>::new(8);
        CaptureInput {
            stream: PinnedCaptureStream::Test,
            ready: None,
            consumer,
            dropped: Arc::new(AtomicU64::new(0)),
            clock: Arc::new(CaptureClock::default()),
        }
    }

    fn full_ui_step_with_events(
        ctx: &egui::Context,
        studio: &mut Studio,
        frame: &mut eframe::Frame,
        events: Vec<egui::Event>,
    ) {
        studio.midi_last_scan = Some(Instant::now() + Duration::from_secs(86_400));
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(1600.0, 1000.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| eframe::App::update(studio, ctx, frame),
        );
    }

    fn full_ui_step(ctx: &egui::Context, studio: &mut Studio, frame: &mut eframe::Frame) {
        full_ui_step_with_events(ctx, studio, frame, Vec::new());
    }

    #[test]
    fn shared_capture_poll_tracks_keep_single_stream_and_per_lane_meters() {
        let rate = 48_000_u32;
        let frames = 480_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "poll-own");
        let _fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = true;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let bytes = constant_stereo_bytes(frames, 0.25, -0.5);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        let ctx = eg_test_context();
        for _ in 0..3 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| studio.poll_track_input(ctx));
        }
        assert!(
            studio.input_probes.is_empty(),
            "secondary or primary probe reopened during shared capture: {:?}",
            studio.input_probes.keys().collect::<Vec<_>>()
        );
        assert!((track_peak(&studio, 1) - 0.25).abs() < 1e-6, "lane 1 peak {}", track_peak(&studio, 1));
        assert!((track_peak(&studio, 2) - 0.5).abs() < 1e-6, "lane 2 peak {}", track_peak(&studio, 2));
        assert_eq!(studio.track_monitors[&1].next_index(), frames as u64);
        assert_eq!(studio.track_monitors[&2].next_index(), frames as u64);
        // Teardown still owns both lanes until publication.
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        let _ = ctx.run(egui::RawInput::default(), |ctx| studio.poll_track_input(ctx));
        assert!(studio.input_probes.is_empty());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 1);
            let ClipKind::Audio(audio) = &track.clips[0].kind else { panic!("audio") };
            let wav = hound::WavReader::open(&audio.source).unwrap();
            assert_eq!(wav.duration(), frames as u32);
        }
    }

    #[test]
    fn shared_fanout_overflow_latches_common_prefix_and_does_not_resume() {
        let clock = Arc::new(CaptureClock::default());
        let (producer_one, mut consumer_one) = rtrb::RingBuffer::<StereoFrame>::new(64);
        let (producer_two, mut consumer_two) = rtrb::RingBuffer::<StereoFrame>::new(4);
        let dropped_one = Arc::new(AtomicU64::new(0));
        let dropped_two = Arc::new(AtomicU64::new(0));
        let (done, _done_rx) = std::sync::mpsc::sync_channel(1);
        let mut sink = CaptureFanoutSink {
            timed_next_frame: None,
            physical_channels: 2,
            lanes: vec![
                FanoutLane {
                    track_id: 1,
                    selected_channels: InputChannelMap::Mono(0).byte_offsets(),
                    producer: producer_one,
                    monitor: Arc::new(RecordingMonitor::new()),
                    peak: Arc::new(AtomicU32::new(0)),
                },
                FanoutLane {
                    track_id: 2,
                    selected_channels: InputChannelMap::Mono(1).byte_offsets(),
                    producer: producer_two,
                    monitor: Arc::new(RecordingMonitor::new()),
                    peak: Arc::new(AtomicU32::new(0)),
                },
            ],
            clock: Arc::clone(&clock),
            done,
        };
        let armed_ns = arm_capture(&clock);
        let frame_bytes = |index: usize| {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(&(index as f32 + 1.0).to_le_bytes());
            bytes.extend_from_slice(&(-(index as f32 + 100.0)).to_le_bytes());
            bytes
        };
        for index in 0..4 {
            CaptureSinkCore::write_at(&mut sink, &frame_bytes(index), armed_ns);
        }
        assert_eq!(clock.committed_frames(), 4);
        assert!(!clock.group_fault.load(Ordering::Acquire));
        // Frame 5 cannot fit lane 2: latch fault without committing it to lane 1.
        CaptureSinkCore::write_at(&mut sink, &frame_bytes(4), armed_ns);
        assert!(clock.group_fault.load(Ordering::Acquire));
        assert_eq!(clock.fault_frame.load(Ordering::Acquire), 4);
        assert_eq!(clock.fault_track.load(Ordering::Acquire), 2);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), 4);
        assert_eq!(clock.committed_frames(), 4);
        let drain = |consumer: &mut rtrb::Consumer<StereoFrame>| {
            std::iter::from_fn(|| consumer.pop().ok()).collect::<Vec<_>>()
        };
        let first = drain(&mut consumer_one);
        let second = drain(&mut consumer_two);
        assert_eq!(first.len(), 4);
        assert_eq!(second.len(), 4);
        for (index, (one, two)) in first.iter().zip(&second).enumerate() {
            assert_eq!(one.left, index as f32 + 1.0);
            assert_eq!(two.left, -(index as f32 + 100.0));
        }
        // The slow lane recovered capacity, but the latched group fault must
        // not allow later callbacks to append a second gap-filled segment.
        for index in 5..10 {
            CaptureSinkCore::write_at(&mut sink, &frame_bytes(index), armed_ns);
        }
        assert_eq!(clock.committed_frames(), 4);
        assert!(drain(&mut consumer_one).is_empty());
        assert!(drain(&mut consumer_two).is_empty());
        assert_eq!(dropped_one.load(Ordering::Acquire), 0);
        assert_eq!(dropped_two.load(Ordering::Acquire), 0);
    }

    #[test]
    fn group_fault_publication_commits_prefix_and_reports_lane_bounds() {
        let rate = 48_000_u32;
        let frames = 512_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "fault-publish");
        let paths = vec![next_take_path(1).unwrap(), next_take_path(2).unwrap()];
        let mut manual = ManualCapture::new(
            &paths,
            &[(1, InputChannelMap::Mono(0)), (2, InputChannelMap::Mono(1))],
            2,
            rate,
            frames + 64,
        );
        let (_left, _right, bytes) = fixture_bytes(rate, 1, frames);
        let padding = 5_u64;
        let start_frame = 48_000_u64;
        manual.clock.timed_first_offset.store(padding, Ordering::Release);
        manual.feed_blocks(&bytes, &[128, 129], 0);
        manual.clock.latch_group_fault(2, frames as u64);
        manual.install_at(&mut studio, start_frame, None);
        studio.recorder.as_mut().unwrap().timing = Some(RecordingPlan {
            play_from: start_frame,
            start: start_frame,
            end: None,
            count_in: None,
            loop_pass: None,
            session_ticket: 0,
        });
        studio.finish_recording();
        let error = studio.error.clone().expect("group fault must be reported");
        assert!(error.contains("shared capture overrun stopped the group"), "{error}");
        assert!(error.contains("captured frames: 512"), "{error}");
        assert!(error.contains("lane WAV/project extents"), "{error}");
        assert!(
            error.contains(
                "'Rhythm': captured frames: 512; WAV extent: 517 frames; leading padding: 5; project position: frame 48517"
            ),
            "{error}"
        );
        assert!(error.contains("common valid prefix bounds"), "{error}");
        assert!(error.contains("'Rhythm'=517 frames"), "{error}");
        assert!(error.contains("'Lead'=517 frames"), "{error}");
        assert!(studio.status.contains("common-prefix"), "{}", studio.status);
        for (index, track) in studio.project.tracks.iter().enumerate() {
            assert_eq!(track.clips.len(), 1);
            assert_eq!(
                read_mono_bits(&paths[index], rate).len(),
                frames + padding as usize
            );
        }
    }

    #[test]
    fn stop_latches_end_frame_before_finalization_and_ignores_delayed_callbacks() {
        let rate = 48_000_u32;
        let frames = 1024_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "stop-latch");
        let _fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = true;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
        let mut sink = take_fake_fanout_sink();
        let (left, right, bytes) = fixture_bytes(rate, 1, frames + 256);
        pulseaudio::RecordSink::write(&mut sink, &bytes[..frames * 8]);
        assert_eq!(clock.committed_frames(), frames as u64);
        // Real Stop path hands the take to the finalizer and rewinds.
        studio.stop_playback();
        assert!(studio.recorder_is_finalizing());
        assert_eq!(studio.playhead_frame, 0);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), frames as u64);
        // A delayed callback after the stop boundary cannot extend the take.
        pulseaudio::RecordSink::write(&mut sink, &bytes[frames * 8..]);
        assert_eq!(clock.committed_frames(), frames as u64);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), frames as u64);
        drop(sink);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        for (index, track) in studio.project.tracks.iter().enumerate() {
            assert_eq!(track.clips.len(), 1);
            let ClipKind::Audio(audio) = &track.clips[0].kind else { panic!("audio") };
            let bits = read_mono_bits(&audio.source, rate);
            assert_eq!(bits.len(), frames);
            let expected = if index == 0 { &left } else { &right };
            assert_eq!(bits[0], expected[0].to_bits());
            assert_eq!(bits[frames - 1], expected[frames - 1].to_bits());
        }
    }

    #[test]
    fn dropping_finalizing_recording_joins_blocked_writer_before_returning() {
        let rate = 48_000_u32;
        let frames = 64_usize;
        let dir = std::env::temp_dir().join(format!(
            "rusty-q01-drop-blocked-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("blocked.wav");
        let preview = Arc::new(CapturePreview::new());
        let (mut producer, mut consumer) = rtrb::RingBuffer::<StereoFrame>::new(frames + 16);
        for index in 0..frames {
            producer
                .push(StereoFrame {
                    left: index as f32 / 128.0,
                    right: -(index as f32 / 256.0),
                })
                .unwrap();
        }
        drop(producer);
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let gate_writer = Arc::clone(&gate);
        let stopped = Arc::new(AtomicBool::new(false));
        let writer_stop = Arc::clone(&stopped);
        let clock = Arc::new(CaptureClock {
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        for _ in 0..frames {
            assert!(clock.commit_frame());
        }
        let writer = spawn_wav_writer_from(
            partial_path(&path),
            move |stopping| {
                if stopping {
                    let (lock, cvar) = &*gate_writer;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = cvar.wait(released).unwrap();
                    }
                }
                consumer.pop().ok()
            },
            move || writer_stop.load(Ordering::Acquire),
            rate,
            2,
            Arc::clone(&preview),
            None,
            None,
        )
        .unwrap();
        let mut studio = Studio::with_sample_rate(rate);
        studio.project = Project::new("drop", Tempo::from_bpm(120.0).unwrap());
        studio.recorder = Some(ActiveRecording {
            input_stream: Some(PinnedCaptureStream::Test),
            #[cfg(feature = "native-pipewire")]
            native: None,
            tap: None,
            timing: None,
            stop: Arc::clone(&stopped),
            worker: Some(writer),
            dropped: Arc::new(AtomicU64::new(0)),
            path: path.clone(),
            track_id: 1,
            start_frame: 0,
            arm_frame: 0,
            armed_ns: 0,
            clock,
            output_delay_frames: 0,
            calibration: None,
            preview,
            alignment: RecordingAlignment::default(),
            progress_frames: 0,
            progress_at: Instant::now(),
            passes: None,
        });
        assert!(studio.begin_finalize_recording_async());
        let gate_release = Arc::clone(&gate);
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            let (lock, cvar) = &*gate_release;
            let mut released = lock.lock().unwrap();
            *released = true;
            cvar.notify_all();
        });
        let recording = studio.recorder.take().unwrap();
        let started = Instant::now();
        drop(recording);
        let elapsed = started.elapsed();
        let _ = releaser.join();
        assert!(
            elapsed >= Duration::from_millis(100),
            "drop returned before the transferred finalizer writer was released: {elapsed:?}"
        );
        let wav = hound::WavReader::open(&path).unwrap();
        assert_eq!(wav.duration() as u64, frames as u64);
        assert!(!partial_path(&path).exists(), "finalizer publishes the prepared file");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn application_exit_wait_finishes_blocked_recording_finalization() {
        let rate = 48_000_u32;
        let frames = 64_usize;
        let dir = std::env::temp_dir().join(format!(
            "rusty-q01-exit-blocked-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("exit-blocked.wav");
        let preview = Arc::new(CapturePreview::new());
        let (mut producer, mut consumer) = rtrb::RingBuffer::<StereoFrame>::new(frames + 16);
        for index in 0..frames {
            producer
                .push(StereoFrame {
                    left: index as f32 / 128.0,
                    right: -(index as f32 / 256.0),
                })
                .unwrap();
        }
        drop(producer);
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let gate_writer = Arc::clone(&gate);
        let stopped = Arc::new(AtomicBool::new(false));
        let writer_stop = Arc::clone(&stopped);
        let clock = Arc::new(CaptureClock {
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        for _ in 0..frames {
            assert!(clock.commit_frame());
        }
        let writer = spawn_wav_writer_from(
            partial_path(&path),
            move |stopping| {
                if stopping {
                    let (lock, cvar) = &*gate_writer;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = cvar.wait(released).unwrap();
                    }
                }
                consumer.pop().ok()
            },
            move || writer_stop.load(Ordering::Acquire),
            rate,
            2,
            Arc::clone(&preview),
            None,
            None,
        )
        .unwrap();
        let mut studio = Studio::with_sample_rate(rate);
        studio.project = Project::new("exit", Tempo::from_bpm(120.0).unwrap());
        studio.project.tracks = vec![Track::new(1, "Take", TrackKind::Audio)];
        studio.next_id = 100;
        studio.settings.preferred_sample_rate = Some(rate);
        studio.recorder = Some(ActiveRecording {
            input_stream: Some(PinnedCaptureStream::Test),
            #[cfg(feature = "native-pipewire")]
            native: None,
            tap: None,
            timing: None,
            stop: Arc::clone(&stopped),
            worker: Some(writer),
            dropped: Arc::new(AtomicU64::new(0)),
            path: path.clone(),
            track_id: 1,
            start_frame: 0,
            arm_frame: 0,
            armed_ns: 0,
            clock,
            output_delay_frames: 0,
            calibration: None,
            preview,
            alignment: RecordingAlignment::default(),
            progress_frames: 0,
            progress_at: Instant::now(),
            passes: None,
        });
        assert!(studio.begin_finalize_recording_async());
        let gate_release = Arc::clone(&gate);
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            let (lock, cvar) = &*gate_release;
            let mut released = lock.lock().unwrap();
            *released = true;
            cvar.notify_all();
        });
        let mut app = RustyApp {
            phase: AppPhase::Running(Box::new(studio)),
            last_size: None,
            startup: StartupTrace::new(Instant::now()),
        };
        let started = Instant::now();
        eframe::App::on_exit(&mut app, None);
        let elapsed = started.elapsed();
        let _ = releaser.join();
        assert!(
            elapsed >= Duration::from_millis(100),
            "on_exit returned before recording finalization drained: {elapsed:?}"
        );
        let AppPhase::Running(studio) =
            std::mem::replace(&mut app.phase, AppPhase::Switching)
        else {
            panic!("studio phase changed");
        };
        assert!(studio.recorder.is_none(), "{:?}", studio.error);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        let ClipKind::Audio(audio) = &studio.project.tracks[0].clips[0].kind else {
            panic!("audio")
        };
        let wav = hound::WavReader::open(&audio.source).unwrap();
        assert_eq!(wav.duration() as u64, frames as u64);
        drop(studio);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stop_rewind_immediate_record_uses_async_finalization_and_cursor_zero() {
        let rate = 48_000_u32;
        let frames = 1024_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "stop-restart");
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = false;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        assert!(studio.playing);
        assert_eq!(fanout.transport_starts(), 1);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, frames);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        // Real Stop/rewind returns while the finalizer drains.
        studio.stop_playback();
        assert!(studio.recorder_is_finalizing());
        assert!(!studio.playing);
        assert_eq!(studio.playhead_frame, 0);
        assert!(studio.project.tracks.iter().all(|track| track.clips.is_empty()));
        // Immediate Record during finalization queues one intent at cursor 0.
        studio.toggle_recording();
        let queued = studio
            .recorder
            .as_ref()
            .unwrap()
            .preview
            .control
            .lock()
            .unwrap()
            .queued
            .clone()
            .expect("record queued intent");
        assert_eq!(queued.cursor_frame, 0);
        assert!(!queued.was_playing);
        assert!(studio.status.contains("record queued"));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !(studio.recorder.is_some() && !studio.recorder_is_finalizing()) {
            studio.poll_recording_input();
            if studio.recorder.is_none() && studio.error.is_some() {
                panic!("queued restart failed: {:?}", studio.error);
            }
            assert!(
                Instant::now() < deadline,
                "queued restart timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.playing);
        assert_eq!(studio.playhead_frame, 0);
        assert_eq!(studio.recorder.as_ref().unwrap().start_frame, 0);
        assert_eq!(fanout.transport_starts(), 2);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 1);
        }
        // Publish the restarted pass and confirm both passes remain separate.
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 2, frames);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "second finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 2);
        }
        assert_eq!(studio.history.undo_len(), 2);
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn queued_playing_restart_restores_explicit_cursor_instead_of_live_position() {
        let rate = 48_000_u32;
        let frames = 1024_usize;
        let (mut studio, dir, _devices) = two_armed_audio_studio(rate, "queued-cursor");
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "queued-warp-stream.wav",
            260_000,
            0,
            8 * PPQ,
            Some(test_warp_ratio_settings()),
        );
        clear_streamed_test_playheads(&source);
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = true;
        studio.playhead_frame = 1234;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, frames);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        studio.toggle_recording();
        let queued = studio
            .recorder
            .as_ref()
            .unwrap()
            .preview
            .control
            .lock()
            .unwrap()
            .queued
            .clone()
            .expect("queued intent");
        assert_eq!(queued.cursor_frame, 1234);
        assert!(queued.was_playing);
        // Transport advances while the previous take finalizes.
        studio.playhead_frame = 5000;
        let gate = PrepGateGuard::warped(&source);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_WARPED_PREP_WAITING.load(Ordering::Acquire) {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(300),
                "delayed warp publication blocked UI: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "warped prep never blocked: {:?}", studio.error);
            std::thread::sleep(Duration::from_millis(1));
        }
        // Live transport advances further while the warp reader is delayed.
        studio.playhead_frame = 7000;
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !(studio.recorder.is_some() && !studio.recorder_is_finalizing()) {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(started.elapsed() < Duration::from_millis(300), "queued restart poll blocked: {:?}", started.elapsed());
            if studio.recorder.is_none() && studio.error.is_some() {
                panic!("queued restart failed: {:?}", studio.error);
            }
            assert!(
                Instant::now() < deadline,
                "queued restart timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.playing);
        assert_eq!(studio.error, None);
        assert_eq!(studio.playhead_frame, 1234);
        assert_eq!(studio.recorder.as_ref().unwrap().start_frame, 1234);
        assert_eq!(fanout.transport_starts(), 1);
        assert_eq!(
            streamed_test_playheads(&source),
            vec![1234],
            "queued streamed warp voice must be primed at the saved restart origin, not the live position"
        );
        studio.project.tracks[0].clips.clear();
        studio.project.tracks[1].clips.clear();
        let mut actual = studio.compiled_graph().unwrap();
        assert!(studio.prepared_live_media_override.is_none());
        let mut reference = Studio::with_sample_rate(rate);
        reference.project = studio.project.clone();
        reference.project.metronome_enabled = false;
        reference.view = View::Arrangement;
        reference.playback_view = View::Arrangement;
        reference.media_loader = MediaLoader::new(dir.dir.join("queued-warp-ref-cache"), true)
            .with_resident_threshold(0);
        reference.decode_cached(&source).unwrap();
        reference.playhead_frame = 1234;
        let mut expected = reference.compiled_graph().unwrap();
        let mut nonzero = false;
        for position in 1234..1234 + 2048 {
            let actual_frame = actual.render_frame(position);
            let expected_frame = expected.render_frame(position);
            assert_eq!(
                (actual_frame.left.to_bits(), actual_frame.right.to_bits()),
                (expected_frame.left.to_bits(), expected_frame.right.to_bits()),
                "queued streamed warp initial output differs at frame {position}"
            );
            nonzero |= actual_frame.left != 0.0 || actual_frame.right != 0.0;
        }
        assert!(nonzero, "streamed warp backing layer was silent after queued restart");
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn queued_streamed_warp_discards_live_refresh_voice_for_cursor_origin() {
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "queued-warp-live-refresh");
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "queued-warp-live-refresh.wav",
            260_000,
            0,
            8 * PPQ,
            Some(test_warp_ratio_settings()),
        );
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        clear_streamed_test_playheads(&source);
        let fanout = FakeFanoutGuard::enable();
        studio.playhead_frame = 1234;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, 128);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        studio.toggle_recording();
        // Live transport advances while the take finalizes and its refresh
        // worker prepares voices for the live position.
        studio.playhead_frame = 5000;
        let deadline = Instant::now() + Duration::from_secs(10);
        while !(studio.recorder.is_some() && !studio.recorder_is_finalizing()) {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(300),
                "queued warp live-refresh poll blocked UI: {:?}",
                started.elapsed()
            );
            assert!(
                Instant::now() < deadline,
                "queued warp live-refresh timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.playhead_frame, 1234);
        assert_eq!(studio.recorder.as_ref().unwrap().start_frame, 1234);
        assert_eq!(
            streamed_test_playheads(&source),
            vec![5000, 1234],
            "queued restart must discard the live-refresh voice and prepare at the cursor"
        );
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn queued_streamed_warp_primes_at_resolved_recording_plan_origin() {
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) = two_armed_audio_studio(rate, "queued-plan-origin");
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "queued-plan-origin.wav",
            260_000,
            0,
            8 * PPQ,
            Some(test_warp_ratio_settings()),
        );
        clear_streamed_test_playheads(&source);
        studio.project.count_in_bars = 1;
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = false;
        studio.playhead_frame = 120_000;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        // One bar of count-in at 120 BPM is 96,000 frames; the take starts
        // at the cursor but playback compiles at plan.play_from = 24,000.
        assert_eq!(studio.playhead_frame, 24_000);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, 1024);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        studio.playhead_frame = 120_000;
        studio.toggle_recording();
        let queued = studio
            .recorder
            .as_ref()
            .unwrap()
            .preview
            .control
            .lock()
            .unwrap()
            .queued
            .clone()
            .expect("queued intent");
        assert_eq!(queued.cursor_frame, 120_000);
        studio.playhead_frame = 150_000;
        let deadline = Instant::now() + Duration::from_secs(10);
        while !(studio.recorder.is_some() && !studio.recorder_is_finalizing()) {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(started.elapsed() < Duration::from_millis(300), "plan-origin poll blocked: {:?}", started.elapsed());
            assert!(Instant::now() < deadline, "plan-origin restart timed out: {:?} {}", studio.error, studio.status);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.playhead_frame, 24_000);
        assert_eq!(
            streamed_test_playheads(&source),
            vec![24_000],
            "queued warp voice must be primed at the resolved plan play_from, not the raw cursor or live position"
        );
        studio.project.tracks[0].clips.clear();
        studio.project.tracks[1].clips.clear();
        let mut actual = studio.compiled_graph().unwrap();
        let mut reference = Studio::with_sample_rate(rate);
        reference.project = studio.project.clone();
        reference.project.metronome_enabled = false;
        reference.view = View::Arrangement;
        reference.playback_view = View::Arrangement;
        reference.media_loader = MediaLoader::new(dir.dir.join("plan-origin-ref-cache"), true)
            .with_resident_threshold(0);
        reference.decode_cached(&source).unwrap();
        reference.playhead_frame = 24_000;
        let mut expected = reference.compiled_graph().unwrap();
        let mut nonzero = false;
        for position in 24_000..24_000 + 1024 {
            let actual_frame = actual.render_frame(position);
            let expected_frame = expected.render_frame(position);
            assert_eq!(
                (actual_frame.left.to_bits(), actual_frame.right.to_bits()),
                (expected_frame.left.to_bits(), expected_frame.right.to_bits()),
                "count-in queued warp initial output differs at frame {position}"
            );
            nonzero |= actual_frame.left != 0.0 || actual_frame.right != 0.0;
        }
        assert!(nonzero);
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn recording_prepares_capture_and_writers_before_releasing_transport() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "start-order");
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = false;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        assert_eq!(fanout.transport_starts(), 1);
        assert_eq!(fanout.events(), vec!["open", "writers", "transport"]);
        let plan = studio
            .recorder
            .as_ref()
            .unwrap()
            .timing
            .expect("ordinary stopped start uses one engine start boundary");
        assert_eq!((plan.play_from, plan.start, plan.count_in), (0, 0, None));
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn failed_shared_open_does_not_start_or_pause_transport() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "start-fail");
        let fanout = FakeFanoutGuard::enable()
            .enable_transport()
            .fail_next("simulated input open failure");
        studio.playing = false;
        let before = studio.project.clone();
        studio.toggle_recording();
        assert!(studio.recorder.is_none());
        assert!(!studio.playing);
        assert_eq!(fanout.transport_starts(), 0);
        assert_eq!(fanout.events(), vec!["open_failed"]);
        assert!(studio
            .error
            .as_deref()
            .is_some_and(|error| error.contains("simulated input open failure")));
        assert_eq!(studio.project, before);
        drop(fanout);
    }

    #[test]
    fn ordinary_placement_uses_tempo_map_and_subtick_offsets_without_truncation() {
        let rate = 48_000_u32;
        let frames = 1024_usize;
        let start_frame = 30_017_u64;
        let mut studio = Studio::with_sample_rate(rate);
        studio.project = Project::new("Ordinary placement", Tempo::from_bpm(120.0).unwrap());
        studio
            .project
            .tempo_map
            .insert(MusicalTime::from_ticks(480), Tempo::from_bpm(60.0).unwrap())
            .unwrap();
        studio.project.metronome_enabled = false;
        studio.view = View::Arrangement;
        studio.playback_view = View::Arrangement;
        studio.next_id = 100;
        studio.settings.preferred_sample_rate = Some(rate);
        studio.project.tracks = vec![
            Track::new(1, "One", TrackKind::Audio),
            Track::new(2, "Two", TrackKind::Audio),
        ];
        studio.selected_track = Some(1);
        studio.history = ProjectHistory::new(&studio.project);
        let _take_dir = TestTakeDir::new("ordinary-placement");
        let paths = [next_take_path(1).unwrap(), next_take_path(2).unwrap()];
        let check = |studio: &Studio, track_id: u64| {
            let track = studio.project.tracks.iter().find(|track| track.id == track_id).unwrap();
            let clip = track.clips.last().expect("recorded clip");
            let ClipKind::Audio(audio) = &clip.kind else { panic!("audio") };
            let map = studio.playback_tempo_map();
            let frame_at = |tick| {
                map.sample_frame_at(MusicalTime::from_ticks(tick), rate).unwrap()
            };
            assert!(
                (800..900).contains(&clip.start.ticks()),
                "ordinary take ignored tempo map: start tick {}",
                clip.start.ticks()
            );
            let offset_frames = audio_placement_offset_frames(audio, rate);
            assert_ne!(offset_frames, 0, "off-grid start lost its sample offset");
            assert!(
                (frame_at(clip.start.ticks()) as i64 + offset_frames - start_frame as i64).abs() <= 1,
                "sample offset does not restore the start frame"
            );
            let end_tick = clip.start.ticks() + clip.duration.ticks();
            assert!(
                frame_at(end_tick) >= start_frame + frames as u64,
                "clip end truncated recorded tail: end tick frame {} < {}",
                frame_at(end_tick),
                start_frame + frames as u64
            );
            assert!(clip.duration.ticks() < 30, "duration used opening tempo: {}", clip.duration.ticks());
        };
        let mut single = ManualCapture::new(
            &paths[..1],
            &[(1, InputChannelMap::Mono(0))],
            2,
            rate,
            frames + 64,
        );
        let (_, _, bytes) = fixture_bytes(rate, 1, frames);
        single.feed_blocks(&bytes, &[257, 128], 0);
        single.install_at(&mut studio, start_frame, None);
        studio.finish_recording();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        check(&studio, 1);
        let group_paths = vec![next_take_path(1).unwrap(), next_take_path(2).unwrap()];
        let mut group = ManualCapture::new(
            &group_paths,
            &[(1, InputChannelMap::Mono(0)), (2, InputChannelMap::Mono(1))],
            2,
            rate,
            frames + 64,
        );
        let (_, _, bytes) = fixture_bytes(rate, 2, frames);
        group.feed_blocks(&bytes, &[512, 1], 0);
        group.install_at(&mut studio, start_frame, None);
        studio.finish_recording();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        check(&studio, 1);
        check(&studio, 2);
    }

    #[test]
    fn mixed_midi_and_audio_arms_reject_independently_of_selection() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "mixed-dispatch");
        let mut midi = Track::new(3, "Keys", TrackKind::Midi);
        midi.armed = true;
        studio.project.tracks.push(midi);
        assert!(studio.resolve_record_dispatch().is_err());
        for selected in [None, Some(1_u64), Some(2_u64), Some(3_u64)] {
            studio.selected_track = selected;
            studio.error = None;
            studio.toggle_recording();
            assert!(studio.recorder.is_none());
            assert!(studio.midi_take.is_none());
            let error = studio.error.clone().expect("mixed arms must be rejected");
            assert!(error.contains("audio") && error.contains("MIDI"), "{error}");
            assert!(studio.project.tracks.iter().all(|track| track.armed));
        }
        // Supported single-kind armed dispatch does not depend on selection.
        studio.project.tracks[0].armed = false;
        studio.project.tracks[1].armed = false;
        studio.selected_track = Some(2);
        assert_eq!(
            studio.resolve_record_dispatch().unwrap(),
            RecordDispatch::Midi {
                track_id: 3,
                arm_selected: false
            }
        );
        studio.project.tracks[2].armed = false;
        studio.selected_track = Some(2);
        assert_eq!(
            studio.resolve_record_dispatch().unwrap(),
            RecordDispatch::Audio {
                targets: vec![2],
                arm_selected: true
            }
        );
    }

    #[test]
    fn single_armed_alsa_target_retires_unarmed_selected_probe() {
        let rate = 48_000_u32;
        let dir = TestTakeDir::new("alsa-single-owner");
        let source = CaptureSource {
            id: cpal::DeviceId::new(cpal::HostId::Alsa, "hw:q01"),
            label: "Q01 ALSA".into(),
            channels: 2,
        };
        let mut studio = Studio::with_sample_rate(rate);
        studio.project = Project::new("ALSA ownership", Tempo::from_bpm(120.0).unwrap());
        studio.project.metronome_enabled = false;
        studio.view = View::Arrangement;
        studio.playback_view = View::Arrangement;
        studio.next_id = 100;
        studio.settings.preferred_sample_rate = Some(rate);
        let mut first = Track::new(1, "Armed", TrackKind::Audio);
        first.armed = true;
        first.record_input_id = Some(source.saved_id().into_owned());
        first.record_input = Some(source.label.clone());
        first.record_input_channels = RecordInputChannels::Mono1;
        let mut second = Track::new(2, "Selected", TrackKind::Audio);
        second.record_input_id = Some(source.saved_id().into_owned());
        second.record_input = Some(source.label.clone());
        second.record_input_channels = RecordInputChannels::Mono1;
        studio.project.tracks = vec![first, second];
        studio.selected_track = Some(2);
        studio.capture_devices = Some((Instant::now(), Ok(vec![source.clone()])));
        studio.history = ProjectHistory::new(&studio.project);
        for track_id in [1_u64, 2_u64] {
            studio.input_probes.insert(
                track_id,
                InputProbe {
                    source_id: source.id.clone(),
                    channels: InputChannelMap::Mono(0),
                    rate,
                    input: Ok(fake_capture_input()),
                    attempted_at: Instant::now(),
                },
            );
        }
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = false;
        studio.playhead_frame = 432;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.playhead_frame, 432);
        assert_eq!(studio.recorder.as_ref().unwrap().start_frame, 432);
        assert_eq!(fanout.transport_starts(), 1);
        assert!(studio.input_probes.is_empty(), "competing probes survived start");
        assert!(studio.project.tracks[0].armed);
        drop(studio);
        drop(fanout);
        drop(dir);
    }

    #[test]
    fn full_ui_frames_keep_async_recording_commit_separate_from_open_history() {
        let rate = 48_000_u32;
        let frames = 512_usize;
        let (mut studio, dir, _devices) = two_armed_audio_studio(rate, "history-frame");
        studio.state_root = Some(dir.dir.clone());
        let _fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = true;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, frames);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        let ctx = eg_test_context();
        let mut frame = eframe::Frame::_new_kittest();
        // An unrelated edit is in progress under a held pointer while the
        // take stops. Studio::update's real gesture observer keeps that edit
        // pending instead of committing it.
        studio.project.tracks[0].volume = 0.42;
        full_ui_step_with_events(
            &ctx,
            &mut studio,
            &mut frame,
            vec![egui::Event::PointerButton {
                pos: Pos2::new(-100.0, -100.0),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(studio.history.undo_len(), 0);
        assert!(studio.history.pending.is_some());
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        // Full frame while the pointer is still held: publication is deferred
        // and the unrelated gesture is still open, even if the finalizer is
        // already finished. Keep feeding the press event so egui retains the
        // held pointer state across this synthetic run loop.
        full_ui_step_with_events(
            &ctx,
            &mut studio,
            &mut frame,
            vec![egui::Event::PointerButton {
                pos: Pos2::new(-100.0, -100.0),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(studio.history.undo_len(), 0);
        assert!(studio.history.pending.is_some());
        assert!(studio.project.tracks.iter().all(|track| track.clips.is_empty()));
        assert!(studio.recorder_is_finalizing());
        // Release frame: poll_recording_input still sees History pending at
        // the start of the frame and defers; end-of-frame History commits only
        // the unrelated edit.
        full_ui_step_with_events(
            &ctx,
            &mut studio,
            &mut frame,
            vec![egui::Event::PointerButton {
                pos: Pos2::new(-100.0, -100.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(studio.history.undo_len(), 1);
        assert!(studio.history.pending.is_none());
        assert!(studio.project.tracks.iter().all(|track| track.clips.is_empty()));
        assert!(studio.recorder_is_finalizing());
        // Later frames poll the finished finalizer and commit the pass as its
        // own History entry, separate from the unrelated edit.
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            full_ui_step(&ctx, &mut studio, &mut frame);
            assert!(
                Instant::now() < deadline,
                "finalizing take did not publish through UI frames: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(studio.history.undo_len(), 2);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 1);
        }
        // Undo once removes only the pass; the unrelated edit stays.
        studio.history_step(false);
        assert!(studio.project.tracks.iter().all(|track| track.clips.is_empty()));
        assert!((studio.project.tracks[0].volume - 0.42).abs() < 1e-6);
        studio.history_step(false);
        assert!((studio.project.tracks[0].volume - 1.0).abs() < 1e-6);
        studio.history_step(true);
        assert!((studio.project.tracks[0].volume - 0.42).abs() < 1e-6);
        studio.history_step(true);
        assert!(studio.project.tracks.iter().all(|track| track.clips.len() == 1));
    }

    fn successful_writer_worker(
        path: PathBuf,
        rate: u32,
        frames: usize,
    ) -> std::thread::JoinHandle<Result<FinalizedRecording, String>> {
        std::thread::spawn(move || {
            let partial = partial_path(&path);
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&partial)
                .map_err(|error| format!("create partial: {error}"))?;
            let (mut producer, consumer) = rtrb::RingBuffer::<StereoFrame>::new(frames + 8);
            for index in 0..frames {
                producer
                    .push(StereoFrame {
                        left: (index as f32 / 128.0) % 0.25,
                        right: -(index as f32 / 256.0),
                    })
                    .unwrap();
            }
            drop(producer);
            write_take(
                file,
                consumer,
                || true,
                rate,
                1,
                Arc::new(CapturePreview::new()),
                None,
                None,
            )
        })
    }

    fn failed_writer_worker(
        path: Option<PathBuf>,
        error: &'static str,
    ) -> std::thread::JoinHandle<Result<FinalizedRecording, String>> {
        std::thread::spawn(move || {
            if let Some(path) = path {
                fs::write(partial_path(&path), b"unfinalized writer bytes").unwrap();
            }
            Err(error.to_string())
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn install_result_recording(
        studio: &mut Studio,
        paths: Vec<PathBuf>,
        workers: Vec<std::thread::JoinHandle<Result<FinalizedRecording, String>>>,
        rate: u32,
        input_stream: Option<PinnedCaptureStream>,
    ) -> Arc<CaptureClock> {
        assert!(!paths.is_empty());
        assert_eq!(paths.len(), workers.len());
        let track_ids: Vec<u64> = studio
            .project
            .tracks
            .iter()
            .take(paths.len())
            .map(|track| track.id)
            .collect();
        assert_eq!(track_ids.len(), paths.len());
        let clock = Arc::new(CaptureClock {
            sample_rate: rate,
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        let preview = Arc::new(CapturePreview::new());
        let mut paths = paths.into_iter();
        let mut workers = workers.into_iter();
        let primary_path = paths.next().unwrap();
        let primary_worker = workers.next().unwrap();
        let mut secondary = Vec::new();
        for (track_id, path, worker) in (track_ids.iter().copied().skip(1))
            .zip(paths)
            .zip(workers)
            .map(|((track_id, path), worker)| (track_id, path, worker))
        {
            secondary.push(SecondaryTake {
                path,
                track_id,
                worker: Some(worker),
                dropped: Arc::new(AtomicU64::new(0)),
                calibration: None,
                output_delay_frames: 0,
                arm_frame: 0,
            });
        }
        preview.set_secondary(secondary);
        studio.recorder = Some(ActiveRecording {
            input_stream,
            #[cfg(feature = "native-pipewire")]
            native: None,
            tap: None,
            timing: None,
            stop: Arc::new(AtomicBool::new(false)),
            worker: Some(primary_worker),
            dropped: Arc::new(AtomicU64::new(0)),
            path: primary_path,
            track_id: track_ids[0],
            start_frame: 0,
            arm_frame: 0,
            armed_ns: 0,
            clock: Arc::clone(&clock),
            output_delay_frames: 0,
            calibration: None,
            preview,
            alignment: RecordingAlignment::default(),
            progress_frames: 0,
            progress_at: Instant::now(),
            passes: None,
        });
        clock
    }

    #[test]
    fn group_writer_failures_are_atomic_and_preserve_surviving_media() {
        let rate = 48_000_u32;
        for (case, fail_primary, fail_secondary) in [
            ("secondary", false, true),
            ("primary", true, false),
            ("both", true, true),
        ] {
            let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, &format!("writer-fail-{case}"));
            let paths = vec![next_take_path(1).unwrap(), next_take_path(2).unwrap()];
            let workers = vec![
                if fail_primary {
                    failed_writer_worker(Some(paths[0].clone()), "primary disk full")
                } else {
                    successful_writer_worker(paths[0].clone(), rate, 128)
                },
                if fail_secondary {
                    failed_writer_worker(Some(paths[1].clone()), "secondary disk full")
                } else {
                    successful_writer_worker(paths[1].clone(), rate, 128)
                },
            ];
            let before = studio.project.clone();
            let clock = install_result_recording(&mut studio, paths.clone(), workers, rate, None);
            for _ in 0..128 {
                assert!(clock.commit_frame());
            }
            studio.finish_recording();
            let error = studio.error.clone().unwrap_or_else(|| panic!("{case}: writer failure not reported"));
            assert!(error.contains("recording writer failed"), "{case}: {error}");
            assert!(studio.status.contains("not added"), "{case}: {}", studio.status);
            assert_eq!(studio.project, before, "{case}: group project mutated");
            assert_eq!(studio.history.undo_len(), 0, "{case}: history mutated");
            for track in &studio.project.tracks {
                assert!(track.clips.is_empty(), "{case}: partial clip committed");
            }
            for (index, failed) in [fail_primary, fail_secondary].into_iter().enumerate() {
                let partial = partial_path(&paths[index]);
                if failed {
                    assert!(partial.exists(), "{case}: failed lane partial was not preserved");
                    assert!(!paths[index].exists(), "{case}: failed lane must not publish a final file");
                    assert!(error.contains(&format!("unfinalized audio remains at {}", partial.display())), "{case}: {error}");
                } else {
                    assert!(paths[index].exists(), "{case}: surviving lane media was not preserved");
                    assert!(!partial.exists(), "{case}: surviving lane partial remained");
                    assert!(error.contains(&format!("recovery media at {}", paths[index].display())), "{case}: {error}");
                }
            }
            assert!(studio.recorder.is_none(), "{case}: recorder left active");
        }
    }

    #[test]
    fn group_writer_failure_cancels_queued_restart_without_committing() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "writer-fail-queued");
        let paths = vec![next_take_path(1).unwrap(), next_take_path(2).unwrap()];
        let workers = vec![
            successful_writer_worker(paths[0].clone(), rate, 128),
            failed_writer_worker(Some(paths[1].clone()), "secondary disk full"),
        ];
        let before = studio.project.clone();
        let clock = install_result_recording(
            &mut studio,
            paths.clone(),
            workers,
            rate,
            Some(PinnedCaptureStream::Test),
        );
        for _ in 0..128 {
            assert!(clock.commit_frame());
        }
        assert!(studio.begin_finalize_recording_async());
        assert!(studio.recorder_is_finalizing());
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "writer failure finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        let error = studio.error.clone().expect("writer failure and canceled queue reported");
        assert!(error.contains("recording writer failed"), "{error}");
        assert!(error.contains("queued recording canceled"), "{error}");
        assert!(studio.status.contains("queued recording canceled"), "{}", studio.status);
        assert_eq!(studio.project, before);
        assert_eq!(studio.history.undo_len(), 0);
        assert!(paths[0].exists(), "surviving primary media must remain as recovery media");
        assert!(partial_path(&paths[1]).exists());
        assert!(studio.recorder.is_none());
    }

    #[test]
    fn ordinary_capture_arm_boundary_keeps_post_boundary_samples_sample_accurately() {
        let (producer, mut consumer) = rtrb::RingBuffer::<StereoFrame>::new(8);
        let (done, _done_rx) = std::sync::mpsc::sync_channel(1);
        let clock = Arc::new(CaptureClock {
            sample_rate: 1_000,
            origin: Instant::now() - Duration::from_secs(10),
            ..CaptureClock::default()
        });
        let dropped = Arc::new(AtomicU64::new(0));
        let monitor = Arc::new(RecordingMonitor::new());
        let mut sink = CaptureSink {
            timed_next_frame: None,
            physical_channels: 1,
            selected_channels: InputChannelMap::Mono(0).byte_offsets(),
            producer,
            dropped: Arc::clone(&dropped),
            monitor: Arc::clone(&monitor),
            clock: Arc::clone(&clock),
            done,
        };
        let armed_ns = arm_capture(&clock);
        // First sample captured 2 ms before the arm boundary at 1 kHz: sample
        // indices 2 and 3 are on/after the boundary and must be retained.
        clock.input_age_ns.store(4_000_000, Ordering::Relaxed);
        let bytes: Vec<u8> = [0.1_f32, 0.2, 0.3, 0.4]
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        // The callback runs 2 ms after arming with a 4 ms input age, so its
        // first sample was captured 2 ms before the boundary.
        CaptureSinkCore::write_at(&mut sink, &bytes, armed_ns + 2_000_000);
        assert_eq!(clock.committed_frames(), 2);
        assert_eq!(clock.first_capture.load(Ordering::Acquire), armed_ns);
        let frames: Vec<_> = std::iter::from_fn(|| consumer.pop().ok()).collect();
        assert_eq!(frames.iter().map(|frame| frame.left).collect::<Vec<_>>(), [0.3, 0.4]);
        assert_eq!(monitor.next_index(), 4);
        assert_eq!(dropped.load(Ordering::Acquire), 0);
    }

    #[test]
    fn ordinary_shared_gate_keeps_impulse_spanning_start_boundary_after_delayed_output() {
        let rate = 1_000_u32;
        let start_frame = 100_u64;
        let origin = 1_000_000_000_u64;
        let delayed_start = origin + 300_000_000;
        let mut builder = GraphBuilder::new(rate);
        builder.add_node(NodeSpec::master(MASTER_ID));
        let graph = builder.build().unwrap();
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        let telemetry = Arc::clone(controller.telemetry());
        telemetry.predicted_playback_delay_us.store(3_000, Ordering::Relaxed);
        controller.seek_arrangement(start_frame, 1).unwrap();
        controller
            .immediate(daw_engine::EngineCommand::BeginRecording {
                start_frame,
                count_in: None,
            })
            .unwrap();
        let clock = Arc::new(CaptureClock {
            live_origin_ns: origin,
            sample_rate: rate,
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        assert!(
            clock
                .timed_gate
                .set(TimedInputGate {
                    telemetry,
                    rate,
                    limit: u64::MAX,
                    offset: None,
                })
                .is_ok()
        );
        let (done, _done_rx) = std::sync::mpsc::sync_channel(1);
        let (producer_one, mut consumer_one) = rtrb::RingBuffer::new(32);
        let (producer_two, mut consumer_two) = rtrb::RingBuffer::new(32);
        let mut sink = CaptureFanoutSink {
            timed_next_frame: None,
            physical_channels: 2,
            lanes: vec![
                FanoutLane {
                    track_id: 1,
                    selected_channels: InputChannelMap::Mono(0).byte_offsets(),
                    producer: producer_one,
                    monitor: Arc::new(RecordingMonitor::new()),
                    peak: Arc::new(AtomicU32::new(0)),
                },
                FanoutLane {
                    track_id: 2,
                    selected_channels: InputChannelMap::Mono(1).byte_offsets(),
                    producer: producer_two,
                    monitor: Arc::new(RecordingMonitor::new()),
                    peak: Arc::new(AtomicU32::new(0)),
                },
            ],
            clock: Arc::clone(&clock),
            done,
        };
        let left_values: Vec<f32> = (0..12)
            .map(|index| if index == 2 { 1.0 } else { (index as f32 + 100.0) / 1_000.0 })
            .collect();
        let mut bytes = Vec::new();
        for &left in &left_values {
            bytes.extend_from_slice(&left.to_le_bytes());
            bytes.extend_from_slice(&(-left).to_le_bytes());
        }
        // Input arriving before the delayed output callback acknowledges the
        // start has no engine boundary yet and stays out of the take.
        CaptureSinkCore::write_at(&mut sink, &bytes, 100_000_000);
        assert_eq!(clock.committed_frames(), 0);
        engine.process_interleaved_at(&mut vec![0.0; 256], 2, delayed_start);
        // 301 ms after origin against a 300 ms delayed callback + 3 ms
        // predicted output delay: the first two samples precede the boundary
        // and the impulse at sample index 2 is the take's first frame.
        CaptureSinkCore::write_at(&mut sink, &bytes, 301_000_000);
        assert_eq!(clock.committed_frames(), 10);
        let first: Vec<_> = std::iter::from_fn(|| consumer_one.pop().ok()).collect();
        let second: Vec<_> = std::iter::from_fn(|| consumer_two.pop().ok()).collect();
        assert_eq!(first.len(), 10);
        assert_eq!(second.len(), 10);
        assert_eq!(first[0].left, 1.0);
        assert_eq!(second[0].left, -1.0);
        assert_eq!(first[1].left, left_values[3]);
        assert!(!first.iter().any(|frame| frame.left == left_values[0]));
        assert!(!first.iter().any(|frame| frame.left == left_values[1]));
    }

    #[test]
    fn calibrated_ordinary_start_uses_measured_offset_through_timed_gate() {
        let rate = 1_000_u32;
        let start_frame = 100_u64;
        let origin = 1_000_000_000_u64;
        let delayed_start = origin + 200_000_000;
        let mut builder = GraphBuilder::new(rate);
        builder.add_node(NodeSpec::master(MASTER_ID));
        let graph = builder.build().unwrap();
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        let telemetry = Arc::clone(controller.telemetry());
        telemetry.predicted_playback_delay_us.store(3_000, Ordering::Relaxed);
        controller.seek_arrangement(start_frame, 1).unwrap();
        controller
            .immediate(daw_engine::EngineCommand::BeginRecording {
                start_frame,
                count_in: None,
            })
            .unwrap();
        let clock = Arc::new(CaptureClock {
            live_origin_ns: origin,
            sample_rate: rate,
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        assert!(
            clock
                .timed_gate
                .set(TimedInputGate {
                    telemetry,
                    rate,
                    limit: u64::MAX,
                    offset: Some(7),
                })
                .is_ok()
        );
        let (producer, mut consumer) = rtrb::RingBuffer::<StereoFrame>::new(32);
        let (done, _done_rx) = std::sync::mpsc::sync_channel(1);
        let dropped = Arc::new(AtomicU64::new(0));
        let mut sink = CaptureSink {
            timed_next_frame: None,
            physical_channels: 2,
            selected_channels: InputChannelMap::Mono(0).byte_offsets(),
            producer,
            dropped: Arc::clone(&dropped),
            monitor: Arc::new(RecordingMonitor::new()),
            clock: Arc::clone(&clock),
            done,
        };
        let samples: Vec<f32> = (0..12).map(|index| index as f32).collect();
        let bytes: Vec<u8> = samples
            .iter()
            .flat_map(|sample| {
                let mut frame = sample.to_le_bytes().to_vec();
                frame.extend_from_slice(&(-sample).to_le_bytes());
                frame
            })
            .collect();
        CaptureSinkCore::write_at(&mut sink, &bytes, 190_000_000);
        assert_eq!(clock.committed_frames(), 0);
        engine.process_interleaved_at(&mut vec![0.0; 256], 2, delayed_start);
        // 205 ms after origin vs 200 ms delayed callback gives +5 generated
        // frames; the measured 7-frame correction shifts the boundary to -2.
        CaptureSinkCore::write_at(&mut sink, &bytes, 205_000_000);
        assert_eq!(clock.committed_frames(), 10);
        let frames: Vec<_> = std::iter::from_fn(|| consumer.pop().ok()).collect();
        assert_eq!(frames.len(), 10);
        assert_eq!(frames[0].left, samples[2]);
        assert_eq!(frames[0].right, samples[2]);
        assert_eq!(frames[9].left, samples[11]);
    }

    struct CaptureHookGuard;

    impl Drop for CaptureHookGuard {
        fn drop(&mut self) {
            TEST_CAPTURE_HOOK.with(|hook| *hook.borrow_mut() = None);
        }
    }

    fn capture_hook(hook: impl FnMut(CaptureHookPoint) + 'static) -> CaptureHookGuard {
        TEST_CAPTURE_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
        CaptureHookGuard
    }

    #[test]
    fn stop_during_in_flight_callback_linearizes_committed_prefix() {
        let (producer, mut consumer) = rtrb::RingBuffer::<StereoFrame>::new(8);
        let (done, _done_rx) = std::sync::mpsc::sync_channel(1);
        let clock = Arc::new(CaptureClock {
            sample_rate: 1_000,
            ..CaptureClock::default()
        });
        let dropped = Arc::new(AtomicU64::new(0));
        let mut sink = CaptureSink {
            timed_next_frame: None,
            physical_channels: 1,
            selected_channels: InputChannelMap::Mono(0).byte_offsets(),
            producer,
            dropped: Arc::clone(&dropped),
            monitor: Arc::new(RecordingMonitor::new()),
            clock: Arc::clone(&clock),
            done,
        };
        let armed_ns = arm_capture(&clock);
        let hook_clock = Arc::clone(&clock);
        let mut stopped_once = false;
        let _hook = capture_hook(move |point| {
            if point == (CaptureHookPoint::FrameCommitted { frame: 1 }) && !stopped_once {
                stopped_once = true;
                hook_clock.request_stop();
            }
        });
        let bytes: Vec<u8> = [0.1_f32, 0.2, 0.3, 0.4]
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        CaptureSinkCore::write_at(&mut sink, &bytes, armed_ns);
        assert_eq!(clock.committed_frames(), 2);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), 2);
        assert!(clock.is_stopped());
        let frames: Vec<_> = std::iter::from_fn(|| consumer.pop().ok()).collect();
        assert_eq!(frames.iter().map(|frame| frame.left).collect::<Vec<_>>(), [0.1, 0.2]);
        // A later callback cannot extend or overwrite the linearized endpoint.
        CaptureSinkCore::write_at(&mut sink, &bytes, armed_ns + 1_000_000);
        assert_eq!(clock.committed_frames(), 2);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), 2);
        assert!(consumer.pop().is_err());
        drop(_hook);
    }

    #[test]
    fn stop_between_fanout_lane_deliveries_keeps_both_lanes_equal() {
        let (producer_one, mut consumer_one) = rtrb::RingBuffer::<StereoFrame>::new(8);
        let (producer_two, mut consumer_two) = rtrb::RingBuffer::<StereoFrame>::new(8);
        let (done, _done_rx) = std::sync::mpsc::sync_channel(1);
        let clock = Arc::new(CaptureClock {
            sample_rate: 1_000,
            ..CaptureClock::default()
        });
        let mut sink = CaptureFanoutSink {
            timed_next_frame: None,
            physical_channels: 2,
            lanes: vec![
                FanoutLane {
                    track_id: 1,
                    selected_channels: InputChannelMap::Mono(0).byte_offsets(),
                    producer: producer_one,
                    monitor: Arc::new(RecordingMonitor::new()),
                    peak: Arc::new(AtomicU32::new(0)),
                },
                FanoutLane {
                    track_id: 2,
                    selected_channels: InputChannelMap::Mono(1).byte_offsets(),
                    producer: producer_two,
                    monitor: Arc::new(RecordingMonitor::new()),
                    peak: Arc::new(AtomicU32::new(0)),
                },
            ],
            clock: Arc::clone(&clock),
            done,
        };
        let armed_ns = arm_capture(&clock);
        let hook_clock = Arc::clone(&clock);
        let mut stopped_once = false;
        let _hook = capture_hook(move |point| {
            if point == (CaptureHookPoint::LaneDelivered { frame: 0 }) && !stopped_once
            {
                stopped_once = true;
                hook_clock.request_stop();
            }
        });
        let mut bytes = Vec::new();
        for left in [1.0_f32, 2.0, 3.0] {
            bytes.extend_from_slice(&left.to_le_bytes());
            bytes.extend_from_slice(&(-left).to_le_bytes());
        }
        CaptureSinkCore::write_at(&mut sink, &bytes, armed_ns);
        assert_eq!(clock.committed_frames(), 1);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), 1);
        assert!(clock.is_stopped());
        assert_eq!(consumer_one.pop().unwrap().left, 1.0);
        assert_eq!(consumer_two.pop().unwrap().left, -1.0);
        assert!(consumer_one.pop().is_err(), "stop inside frame must deliver to both lanes");
        assert!(consumer_two.pop().is_err());
        CaptureSinkCore::write_at(&mut sink, &bytes, armed_ns + 1_000_000);
        assert_eq!(clock.committed_frames(), 1);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), 1);
        drop(_hook);
    }

    fn blocked_writer_handle(
        path: &Path,
        rate: u32,
        frames: usize,
        gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
        stop: Arc<AtomicBool>,
    ) -> std::thread::JoinHandle<Result<FinalizedRecording, String>> {
        let (mut producer, mut consumer) = rtrb::RingBuffer::<StereoFrame>::new(frames + 16);
        for index in 0..frames {
            producer
                .push(StereoFrame {
                    left: index as f32 / 128.0,
                    right: -(index as f32 / 256.0),
                })
                .unwrap();
        }
        drop(producer);
        let writer_stop = Arc::clone(&stop);
        spawn_wav_writer_from(
            partial_path(path),
            move |stopping| {
                if stopping {
                    let (lock, cvar) = &*gate;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = cvar.wait(released).unwrap();
                    }
                }
                consumer.pop().ok()
            },
            move || writer_stop.load(Ordering::Acquire),
            rate,
            1,
            Arc::new(CapturePreview::new()),
            None,
            None,
        )
        .unwrap()
    }

    fn install_blocked_active_take(
        studio: &mut Studio,
        path: &Path,
        rate: u32,
        frames: usize,
        gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
        timing: Option<RecordingPlan>,
    ) -> Arc<CaptureClock> {
        let preview = Arc::new(CapturePreview::new());
        let clock = Arc::new(CaptureClock {
            sample_rate: rate,
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        for _ in 0..frames {
            assert!(clock.commit_frame());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let worker = blocked_writer_handle(path, rate, frames, gate, Arc::clone(&stop));
        let track_id = studio.project.tracks[0].id;
        studio.recorder = Some(ActiveRecording {
            input_stream: Some(PinnedCaptureStream::Test),
            #[cfg(feature = "native-pipewire")]
            native: None,
            tap: None,
            timing,
            stop,
            worker: Some(worker),
            dropped: Arc::new(AtomicU64::new(0)),
            path: path.to_path_buf(),
            track_id,
            start_frame: timing.map_or(0, |plan| plan.start),
            arm_frame: 0,
            armed_ns: 0,
            clock: Arc::clone(&clock),
            output_delay_frames: 0,
            calibration: None,
            preview,
            alignment: RecordingAlignment::default(),
            progress_frames: 0,
            progress_at: Instant::now(),
            passes: None,
        });
        clock
    }

    fn install_blocked_finalizing_take(
        studio: &mut Studio,
        path: &Path,
        rate: u32,
        frames: usize,
        gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
    ) -> Arc<CaptureClock> {
        let clock = install_blocked_active_take(studio, path, rate, frames, gate, None);
        assert!(studio.begin_finalize_recording_async());
        clock
    }

    fn release_blocked_gate(gate: &Arc<(Mutex<bool>, std::sync::Condvar)>) {
        let (lock, cvar) = &**gate;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }

    #[test]
    fn home_shortcut_moves_cursor_while_take_is_draining() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "drain-home");
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let path = next_take_path(1).unwrap();
        install_blocked_finalizing_take(&mut studio, &path, rate, 64, Arc::clone(&gate));
        studio.playing = false;
        studio.playhead_frame = 1_234;
        studio.error = None;
        let ctx = eg_test_context();
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Home,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| studio.editor_shortcuts(ctx),
        );
        assert_eq!(studio.playhead_frame, 0);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.recorder_is_finalizing());
        release_blocked_gate(&gate);
        drop(studio);
    }

    #[test]
    fn toolbar_return_moves_cursor_and_refreshes_while_take_is_draining() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "drain-return");
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let path = next_take_path(1).unwrap();
        install_blocked_finalizing_take(&mut studio, &path, rate, 64, Arc::clone(&gate));
        studio.playing = false;
        studio.playhead_frame = 1_234;
        studio.error = None;
        for track in &mut studio.project.tracks {
            track.armed = false;
        }
        assert_eq!(studio.return_to_start_action(), Some("refresh"));
        assert_eq!(studio.playhead_frame, 0);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        studio.menu_action(Some("refresh"));
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.recorder_is_finalizing());
        release_blocked_gate(&gate);
        drop(studio);
    }

    #[test]
    fn second_stop_during_blocked_drain_cancels_queued_intent_without_joining() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "drain-cancel");
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let path = next_take_path(1).unwrap();
        install_blocked_finalizing_take(&mut studio, &path, rate, 64, Arc::clone(&gate));
        studio.playing = false;
        studio.error = None;
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        let releaser_gate = Arc::clone(&gate);
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            release_blocked_gate(&releaser_gate);
        });
        let started = Instant::now();
        studio.stop_playback();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(150),
            "Stop joined the blocked finalizer on the UI thread: {elapsed:?}"
        );
        assert!(!studio.recorder.as_ref().unwrap().preview.has_queued());
        assert!(studio.recorder_is_finalizing());
        assert_eq!(studio.playhead_frame, 0);
        let _ = releaser.join();
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "blocked finalizer did not finish");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let first = studio.project.tracks.iter().find(|track| track.id == 1).unwrap();
        assert_eq!(first.clips.len(), 1);
    }

    #[test]
    fn shared_capture_meters_publish_current_block_and_secondary_display_path() {
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) = two_armed_audio_studio(rate, "meter-lanes");
        studio.state_root = Some(dir.dir.clone());
        let _fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = true;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        pulseaudio::RecordSink::write(&mut sink, &constant_stereo_bytes(120, 0.25, -0.5));
        assert!((track_peak(&studio, 1) - 0.25).abs() < 1e-6);
        assert!((track_peak(&studio, 2) - 0.5).abs() < 1e-6);
        let meters = studio.visible_input_meters();
        assert!((lane_input_meter(&meters, 1).unwrap().peak - 0.25).abs() < 1e-6);
        assert!((lane_input_meter(&meters, 2).unwrap().peak - 0.5).abs() < 1e-6);
        let selected_meter = studio.visible_input_meter().expect("selected lane meter");
        assert_eq!(selected_meter.track_id, 2);
        assert!((selected_meter.peak - 0.5).abs() < 1e-6);
        let ctx = eg_test_context();
        let paint = |meters: &[InputMeterDisplay]| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        for track_id in [1_u64, 2] {
                            let rect = Rect::from_min_size(
                                Pos2::new(0.0, (track_id as f32 - 1.0) * 20.0),
                                Vec2::new(180.0, 18.0),
                            );
                            paint_input_meter(
                                ui,
                                rect,
                                track_id,
                                lane_input_meter(meters, track_id),
                                None,
                            );
                        }
                    });
                },
            );
        };
        paint(&meters);
        pulseaudio::RecordSink::write(&mut sink, &constant_stereo_bytes(120, 0.0, 0.0));
        assert_eq!(track_peak(&studio, 1), 0.0);
        assert_eq!(track_peak(&studio, 2), 0.0);
        let silent = studio.visible_input_meters();
        assert_eq!(lane_input_meter(&silent, 1).unwrap().peak, 0.0);
        assert_eq!(lane_input_meter(&silent, 2).unwrap().peak, 0.0);
        assert_eq!(lane_input_meter(&silent, 1).unwrap().label, "no input signal");
        assert_eq!(lane_input_meter(&silent, 2).unwrap().label, "no input signal");
        paint(&silent);
        let mut frame = eframe::Frame::_new_kittest();
        full_ui_step(&ctx, &mut studio, &mut frame);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        studio.toggle_recording();
        drop(sink);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "meter test finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
    }

    #[cfg(feature = "native-pipewire")]
    #[test]
    fn native_pipewire_uses_resolved_armed_target_not_selection() {
        let (mut studio, _dir, _devices) = two_armed_audio_studio(48_000, "pw-target");
        studio.backend = Backend::PipeWire;
        studio.project.tracks[1].armed = false;
        studio.selected_track = Some(2);
        let dispatch = studio.resolve_record_dispatch().unwrap();
        let RecordDispatch::Audio { targets, .. } = dispatch else {
            panic!("armed audio track must dispatch audio");
        };
        assert_eq!(targets, vec![1]);
        assert_eq!(studio.pipewire_take_target(Some(targets[0])), Some(1));
        assert_eq!(studio.pipewire_take_target(None), None);
    }

    #[test]
    fn single_capture_fault_publication_reports_contiguous_prefix() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "single-fault-publish");
        studio.project.tracks[1].armed = false;
        studio.history = ProjectHistory::new(&studio.project);
        let path = next_take_path(1).unwrap();
        let clock = install_result_recording(
            &mut studio,
            vec![path.clone()],
            vec![successful_writer_worker(path.clone(), rate, 64)],
            rate,
            None,
        );
        for _ in 0..64 {
            assert!(clock.commit_frame());
        }
        clock.latch_group_fault(1, 64);
        studio.finish_recording();
        let error = studio.error.clone().expect("single capture fault must be reported");
        assert!(error.contains("recording buffer overran on 'Rhythm'"), "{error}");
        assert!(error.contains("captured frames: 64; WAV extent: 64 frames; leading padding: 0; project position: frame 64"), "{error}");
        assert!(error.contains("kept the contiguous prefix"), "{error}");
        assert!(studio.status.contains("common-prefix"), "{}", studio.status);
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        assert_eq!(studio.history.undo_len(), 1);
        assert_eq!(read_mono_bits(&path, rate).len(), 64);
    }

    #[test]
    fn stop_return_record_with_monitor_driver_and_blocked_writer_queues_not_pause() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "stop-return-record");
        studio.backend = Backend::Alsa;
        studio.project.tracks[1].armed = false;
        studio.history = ProjectHistory::new(&studio.project);
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let path = next_take_path(1).unwrap();
        let timing = Some(RecordingPlan {
            play_from: 0,
            start: 0,
            end: None,
            count_in: None,
            loop_pass: None,
            session_ticket: 0,
        });
        let _clock = install_blocked_active_take(
            &mut studio,
            &path,
            rate,
            64,
            Arc::clone(&gate),
            timing,
        );
        studio.playing = true;
        studio.playhead_frame = 1_234;
        studio.error = None;
        studio.stop_playback();
        assert!(studio.recorder_is_finalizing());
        assert!(!studio.playing);
        assert_eq!(studio.playhead_frame, 0);
        assert!(
            studio.recorder.as_ref().unwrap().timing.is_some(),
            "the draining take must still carry its ordinary timing plan"
        );
        // Toolbar Return requests a deferred monitor refresh while the take
        // is still finalizing; it must not compile synchronously on the UI.
        studio.playhead_frame = 432;
        let before_compiles = studio.graph_compiles;
        assert_eq!(studio.return_to_start_action(), Some("refresh"));
        studio.menu_action(Some("refresh"));
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(
            studio.graph_compiles, before_compiles,
            "Return compiled a monitor graph during finalization"
        );
        assert!(
            matches!(
                studio.deferred_publication_refresh,
                Some(DeferredPublicationRefresh::Monitor)
            ),
            "Return must keep its monitor refresh scheduled"
        );
        assert!(studio.recorder_is_finalizing());
        // Pressing Record now must queue the next take, never be consumed as
        // Pause because the draining timing plan still exists.
        studio.toggle_recording();
        assert!(
            studio.recorder.as_ref().unwrap().preview.has_queued(),
            "Record during draining state was consumed as Pause"
        );
        assert!(studio.status.contains("record queued"), "{}", studio.status);
        // Cancel the queued intent, then release the blocked writer and drain.
        studio.finish_recording();
        assert!(!studio.recorder.as_ref().unwrap().preview.has_queued());
        release_blocked_gate(&gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some()
            || studio.publication_rebuild_job.is_some()
            || studio.deferred_publication_refresh.is_some()
        {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "blocked finalizer did not finish");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        let driver = studio
            .driver
            .as_ref()
            .expect("deferred Return must rebuild the stopped monitor driver after finalization");
        assert_eq!(
            driver.telemetry().recording_start.load(Ordering::Acquire),
            0,
            "a rebuilt monitor driver has no waiting recording start"
        );
    }

    #[test]
    fn backend_xrun_before_take_is_ignored_and_mid_take_xrun_freezes_prefix() {
        let clock = Arc::new(CaptureClock {
            sample_rate: 1_000,
            ..CaptureClock::default()
        });
        let (producer, mut consumer) = rtrb::RingBuffer::<StereoFrame>::new(8);
        let dropped = Arc::new(AtomicU64::new(0));
        let (done, _done_rx) = std::sync::mpsc::sync_channel(1);
        let mut sink = CaptureSink {
            timed_next_frame: None,
            physical_channels: 1,
            selected_channels: InputChannelMap::Mono(0).byte_offsets(),
            producer,
            dropped: Arc::clone(&dropped),
            monitor: Arc::new(RecordingMonitor::new()),
            clock: Arc::clone(&clock),
            done,
        };
        // A backend XRUN before the arm/first committed frame is counted but
        // does not fault a take that has not captured PCM yet.
        clock.note_xrun();
        assert_eq!(clock.xruns.load(Ordering::Relaxed), 1);
        assert!(!clock.group_fault.load(Ordering::Acquire));
        assert!(!clock.is_stopped());
        let armed_ns = arm_capture(&clock);
        let frame = |value: f32| value.to_le_bytes().to_vec();
        CaptureSinkCore::write_at(&mut sink, &frame(0.25), armed_ns);
        CaptureSinkCore::write_at(&mut sink, &frame(0.5), armed_ns + 1_000_000);
        assert_eq!(clock.committed_frames(), 2);
        assert_eq!(clock.xruns.load(Ordering::Relaxed), 1);
        // An XRUN after committed frames is an in-take discontinuity. The
        // common prefix freezes before ALSA's recovery callback resumes PCM.
        clock.note_xrun();
        assert_eq!(clock.xruns.load(Ordering::Relaxed), 2);
        assert!(clock.group_fault.load(Ordering::Acquire));
        assert!(clock.is_stopped());
        assert_eq!(clock.fault_kind(), Some(CaptureFaultKind::Discontinuity));
        assert_eq!(clock.fault_frame.load(Ordering::Acquire), 2);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), 2);
        // Successful callback recovery delivers later input; it is ignored
        // instead of compressing the missing interval into the WAV.
        CaptureSinkCore::write_at(&mut sink, &frame(0.75), armed_ns + 2_000_000);
        assert_eq!(clock.committed_frames(), 2);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), 2);
        assert_eq!(consumer.pop().unwrap().left, 0.25);
        assert_eq!(consumer.pop().unwrap().left, 0.5);
        assert!(consumer.pop().is_err());
        assert_eq!(dropped.load(Ordering::Acquire), 0);
    }

    #[test]
    fn group_backend_xrun_reports_discontinuity_and_cancels_queued_restart() {
        let rate = 48_000_u32;
        let frames = 128_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "xrun-queued");
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = true;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
        let mut sink = take_fake_fanout_sink();
        let (left, right, bytes) = fixture_bytes(rate, 1, frames);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        assert_eq!(clock.committed_frames(), frames as u64);
        clock.note_xrun();
        assert_eq!(clock.fault_kind(), Some(CaptureFaultKind::Discontinuity));
        assert_eq!(clock.fault_frame.load(Ordering::Acquire), frames as u64);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), frames as u64);
        // The recovered callback produces PCM after the discontinuity. It
        // must not append past the latched prefix.
        let recovered = constant_stereo_bytes(frames, 0.5, -0.5);
        pulseaudio::RecordSink::write(&mut sink, &recovered);
        assert_eq!(clock.committed_frames(), frames as u64);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), frames as u64);
        drop(sink);
        // The UI poll sees the latched fault and transfers the take to the
        // background finalizer without a manual Stop.
        studio.poll_recording_input();
        assert!(studio.recorder_is_finalizing());
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "XRUN finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        let error = studio.error.clone().expect("group XRUN must be reported");
        assert!(
            error.contains("input XRUN/discontinuity stopped the group; captured frames: 128"),
            "{error}"
        );
        assert!(error.contains("WAV extent: 128 frames"), "{error}");
        assert!(error.contains("leading padding: 0; project position: frame "), "{error}");
        assert!(error.contains("queued recording canceled"), "{error}");
        assert!(!error.contains("recording buffer overran"), "{error}");
        assert!(studio.status.contains("queued recording canceled"), "{}", studio.status);
        assert_eq!(studio.history.undo_len(), 1);
        for (index, track) in studio.project.tracks.iter().enumerate() {
            assert_eq!(track.clips.len(), 1);
            let ClipKind::Audio(audio) = &track.clips[0].kind else {
                panic!("audio")
            };
            let bits = read_mono_bits(&audio.source, rate);
            assert_eq!(bits.len(), frames);
            let expected = if index == 0 { &left } else { &right };
            assert_eq!(bits[0], expected[0].to_bits());
            assert_eq!(bits[frames - 1], expected[frames - 1].to_bits());
        }
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn overflow_with_blocked_writer_finalizes_off_ui_thread_and_cancels_queued_restart() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "overflow-blocked");
        studio.project.tracks[1].armed = false;
        studio.history = ProjectHistory::new(&studio.project);
        let path = next_take_path(1).unwrap();
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let preview = Arc::new(CapturePreview::new());
        let clock = Arc::new(CaptureClock {
            sample_rate: rate,
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        let (producer, consumer) = rtrb::RingBuffer::<StereoFrame>::new(2);
        let stop = Arc::new(AtomicBool::new(false));
        let writer_stop = Arc::clone(&stop);
        let gate_writer = Arc::clone(&gate);
        let mut consumer = consumer;
        let worker = spawn_wav_writer_from(
            partial_path(&path),
            move |_stopping| {
                let (lock, cvar) = &*gate_writer;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = cvar.wait(released).unwrap();
                }
                consumer.pop().ok()
            },
            move || writer_stop.load(Ordering::Acquire),
            rate,
            1,
            Arc::clone(&preview),
            None,
            None,
        )
        .unwrap();
        let (done, _done_rx) = std::sync::mpsc::sync_channel(1);
        let dropped = Arc::new(AtomicU64::new(0));
        let mut sink = CaptureSink {
            timed_next_frame: None,
            physical_channels: 1,
            selected_channels: InputChannelMap::Mono(0).byte_offsets(),
            producer,
            dropped: Arc::clone(&dropped),
            monitor: Arc::new(RecordingMonitor::new()),
            clock: Arc::clone(&clock),
            done,
        };
        let armed_ns = arm_capture(&clock);
        for index in 0..3 {
            let value = index as f32 + 0.25;
            CaptureSinkCore::write_at(
                &mut sink,
                &value.to_le_bytes(),
                armed_ns + index as u64 * 1_000_000,
            );
        }
        assert_eq!(clock.committed_frames(), 2);
        assert!(clock.group_fault.load(Ordering::Acquire));
        assert_eq!(clock.fault_frame.load(Ordering::Acquire), 2);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), 2);
        studio.recorder = Some(ActiveRecording {
            input_stream: Some(PinnedCaptureStream::Test),
            #[cfg(feature = "native-pipewire")]
            native: None,
            tap: None,
            timing: None,
            stop,
            worker: Some(worker),
            dropped: Arc::clone(&dropped),
            path: path.clone(),
            track_id: 1,
            start_frame: 0,
            arm_frame: 0,
            armed_ns,
            clock: Arc::clone(&clock),
            output_delay_frames: 0,
            calibration: None,
            preview,
            alignment: RecordingAlignment::default(),
            progress_frames: 0,
            progress_at: Instant::now(),
            passes: None,
        });
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let safety_gate = Arc::clone(&gate);
        let safety = std::thread::spawn(move || {
            let _ = release_rx.recv_timeout(Duration::from_secs(2));
            release_blocked_gate(&safety_gate);
        });
        let started = Instant::now();
        studio.poll_recording_input();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(150),
            "ring overflow joined a blocked writer on the UI thread: {elapsed:?}"
        );
        assert!(
            studio.recorder_is_finalizing(),
            "ordinary faulted capture must transfer to the background finalizer"
        );
        assert!(clock.group_fault.load(Ordering::Acquire));
        assert_eq!(clock.fault_frame.load(Ordering::Acquire), 2);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), 2);
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        let _ = release_tx.send(());
        safety.join().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "blocked overflow finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        let error = studio.error.clone().expect("overflow and queued cancel must be reported");
        assert!(error.contains("recording buffer overran on 'Rhythm'"), "{error}");
        assert!(error.contains("captured frames: 2; WAV extent: 2 frames; leading padding: 0; project position: frame 2"), "{error}");
        assert!(error.contains("queued recording canceled"), "{error}");
        assert!(studio.status.contains("queued recording canceled"), "{}", studio.status);
        assert_eq!(studio.history.undo_len(), 1);
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        assert_eq!(studio.project.tracks[1].clips.len(), 0);
        assert_eq!(read_mono_bits(&path, rate).len(), 2);
    }

    #[test]
    fn actual_multi_start_with_auto_routes_and_failed_writer_leaves_project_history_unchanged() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "auto-route-fail");
        for track in &mut studio.project.tracks {
            track.record_input = None;
            track.record_input_id = None;
        }
        studio.history = ProjectHistory::new(&studio.project);
        let before = studio.project.clone();
        let before_dirty = studio.dirty;
        assert!(!before_dirty);
        let fanout = FakeFanoutGuard::enable().enable_transport();
        let _writer = FakeWriterOutcomeGuard::sequence([None, Some("simulated disk full")]);
        studio.playing = false;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        assert_eq!(studio.project, before, "resolved Auto routes mutated at start");
        assert!(!studio.dirty);
        assert_eq!(studio.history.undo_len(), 0);
        assert_eq!(fanout.events(), vec!["open", "writers", "transport"]);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, 256);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        studio.stop_playback();
        assert!(studio.recorder_is_finalizing());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "auto-route failed writer finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        let error = studio.error.clone().expect("writer failure must be reported");
        assert!(error.contains("simulated disk full"), "{error}");
        assert!(error.contains("recovery media at"), "{error}");
        assert!(studio.status.contains("not added"), "{}", studio.status);
        assert_eq!(studio.project, before, "failed publication changed Auto routes");
        assert!(!studio.dirty, "failed publication dirtied the project");
        assert_eq!(studio.history.undo_len(), 0, "failed publication added History");
        assert!(
            studio
                .project
                .tracks
                .iter()
                .all(|track| track.record_input.is_none() && track.record_input_id.is_none())
        );
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn actual_multi_start_with_auto_routes_applies_routes_with_take_on_publication() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "auto-route-ok");
        for track in &mut studio.project.tracks {
            track.record_input = None;
            track.record_input_id = None;
        }
        studio.history = ProjectHistory::new(&studio.project);
        let before = studio.project.clone();
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = false;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        assert_eq!(studio.project, before, "resolved Auto routes mutated before publication");
        assert!(!studio.dirty);
        assert_eq!(studio.history.undo_len(), 0);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, 256);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        studio.stop_playback();
        assert!(studio.recorder_is_finalizing());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "auto-route successful finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.history.undo_len(), 1);
        assert!(studio.dirty);
        for (index, track) in studio.project.tracks.iter().enumerate() {
            assert_eq!(track.record_input.as_deref(), Some("Q01 Interface"));
            assert_eq!(track.record_input_id.as_deref(), Some("pulse-q01"));
            assert_eq!(
                track.record_input_channels,
                if index == 0 {
                    RecordInputChannels::Mono1
                } else {
                    RecordInputChannels::Mono2
                }
            );
            assert_eq!(track.clips.len(), 1);
        }
        studio.history_step(false);
        for track in &studio.project.tracks {
            assert!(track.clips.is_empty());
            assert!(track.record_input.is_none());
            assert!(track.record_input_id.is_none());
        }
        studio.history_step(true);
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 1);
            assert_eq!(track.record_input.as_deref(), Some("Q01 Interface"));
            assert_eq!(track.record_input_id.as_deref(), Some("pulse-q01"));
        }
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn session_overflow_warning_preserves_contiguous_slot_prefix() {
        let rate = 48_000_u32;
        let frames = 256_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "session-fault");
        studio.project.tracks[1].armed = false;
        studio.project.session = Some(daw_core::Session::default());
        studio.view = View::Session;
        studio.history = ProjectHistory::new(&studio.project);
        let slot = SessionRecordTarget {
            track: 1,
            scene: 1,
            overdub: None,
            bars: None,
        };
        let plan = studio.session_record_plan(slot);
        let path = next_take_path(1).unwrap();
        let mut manual = ManualCapture::new(
            std::slice::from_ref(&path),
            &[(1, InputChannelMap::Mono(0))],
            2,
            rate,
            frames + 64,
        );
        let (_, _, bytes) = fixture_bytes(rate, 1, frames);
        manual.feed_blocks(&bytes, &[128, 129], 0);
        manual.clock.latch_group_fault(1, frames as u64);
        manual.install_at(&mut studio, plan.start, None);
        studio.recorder.as_mut().unwrap().timing = Some(plan);
        studio.session_record_target = Some(slot);
        studio.finish_recording();
        let error = studio.error.clone().expect("session overflow warning missing");
        assert!(error.contains("recording buffer overran on the slot"), "{error}");
        assert!(error.contains("captured frames: 256; WAV extent: 256 frames; leading padding: 0; project position: frame 256"), "{error}");
        assert!(!error.contains("XRUN"), "{error}");
        assert!(studio.status.contains("common-prefix audio into the slot"), "{}", studio.status);
        assert!(!studio.status.contains("0 dropped input frames"), "{}", studio.status);
        let clip = studio.project.tracks[0]
            .session_slots
            .get(&1)
            .expect("slot clip from contiguous prefix");
        let ClipKind::Audio(audio) = &clip.kind else {
            panic!("audio")
        };
        assert_eq!(audio.source, path);
        assert_eq!(read_mono_bits(&path, rate).len(), frames);
    }

    #[test]
    fn loop_recording_lane_capacity_bounds_handles_and_preserves_existing_comp() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let pass_frames = 64_u64;
        let frames = pass_frames as usize;
        let (mut studio, _dir, _devices) =
            two_armed_audio_studio(rate, "loop-lane-capacity");
        studio.project.tracks[1].armed = false;
        studio.history = ProjectHistory::new(&studio.project);
        let comp_clip = Clip {
            id: 900,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(MidiClip::new(Vec::new())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let mut existing_lanes = Vec::new();
        for index in 0..255_u64 {
            let mut take = comp_clip.clone();
            take.id = 1_000 + index;
            existing_lanes.push(daw_core::TakeLane {
                id: 2_000 + index,
                take,
                partial: false,
            });
        }
        studio.project.tracks[0].take_lanes = existing_lanes;
        studio.project.tracks[0].clips = vec![comp_clip.clone()];
        let before_clips = studio.project.tracks[0].clips.clone();
        let before_lane_ids: Vec<u64> = studio
            .project
            .tracks[0]
            .take_lanes
            .iter()
            .map(|lane| lane.id)
            .collect();
        let path = next_take_path(1).unwrap();
        let passes = LoopPasses::with_limit(pass_frames, path.clone(), 1);
        let clock = Arc::new(CaptureClock {
            sample_rate: rate,
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        arm_capture(&clock);
        let total_frames = frames * 3;
        let (mut producer, mut consumer) = rtrb::RingBuffer::<StereoFrame>::new(total_frames + 8);
        for index in 0..total_frames {
            producer
                .push(StereoFrame {
                    left: 0.1 + index as f32 / 1_000.0,
                    right: -0.1,
                })
                .unwrap();
        }
        drop(producer);
        let stop = Arc::new(AtomicBool::new(false));
        let writer_stop = Arc::clone(&stop);
        let preview = Arc::new(CapturePreview::new());
        let worker = spawn_wav_writer_from(
            partial_path(&path),
            move |_| consumer.pop().ok(),
            move || writer_stop.load(Ordering::Acquire),
            rate,
            2,
            Arc::clone(&preview),
            Some(Arc::clone(&clock)),
            Some(Arc::clone(&passes)),
        )
        .unwrap();
        for _ in 0..total_frames {
            assert!(clock.commit_frame());
        }
        let plan = RecordingPlan {
            play_from: 0,
            start: 0,
            end: None,
            count_in: None,
            loop_pass: Some((0, pass_frames)),
            session_ticket: 0,
        };
        studio.recorder = Some(ActiveRecording {
            input_stream: None,
            #[cfg(feature = "native-pipewire")]
            native: None,
            tap: None,
            timing: Some(plan),
            stop,
            worker: Some(worker),
            dropped: Arc::new(AtomicU64::new(0)),
            path: path.clone(),
            track_id: 1,
            start_frame: 0,
            arm_frame: 0,
            armed_ns: 0,
            clock: Arc::clone(&clock),
            output_delay_frames: 0,
            calibration: None,
            preview,
            alignment: RecordingAlignment::default(),
            progress_frames: 0,
            progress_at: Instant::now(),
            passes: Some(Arc::clone(&passes)),
        });
        studio.finish_recording();
        let error = studio.error.clone().expect("lane limit stop reason missing");
        assert!(error.contains("take lane limit"), "{error}");
        assert!(error.contains("holds 255 of 256"), "{error}");
        assert!(error.contains("existing comp is unchanged"), "{error}");
        assert!(studio.status.contains("lane limit reached"), "{}", studio.status);
        assert!(passes.limit_reached.load(Ordering::Acquire));
        assert_eq!(
            passes.completed.lock().unwrap().len(),
            0,
            "completed handles accumulated past capacity"
        );
        assert_eq!(studio.project.tracks[0].take_lanes.len(), 255);
        assert_eq!(
            studio
                .project
                .tracks[0]
                .take_lanes
                .iter()
                .map(|lane| lane.id)
                .collect::<Vec<_>>(),
            before_lane_ids
        );
        assert_eq!(
            studio.project.tracks[0].clips, before_clips,
            "existing comp changed at the lane limit"
        );
        assert!(path.exists(), "completed pass media was not preserved");
        assert!(!partial_path(&path).exists());
        assert_eq!(read_wav_frame_count(&path), pass_frames);
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        let pass_files: Vec<String> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(&stem))
            .collect();
        assert_eq!(pass_files.len(), 1, "unexpected pass files: {pass_files:?}");
        // At full capacity loop recording is refused before any file or
        // writer handle is created.
        let extra = studio.project.tracks[0].take_lanes[0].clone();
        studio.project.tracks[0].take_lanes.push(daw_core::TakeLane {
            id: 9_999,
            ..extra
        });
        let refused_path = next_take_path(1).unwrap();
        let refused =
            studio.prepare_track_take(refused_path.clone(), 1, AudioInputTap::Master, Some(plan));
        let message = match refused {
            Err(message) => message,
            Ok(_) => panic!("loop recording accepted a full take-lane track"),
        };
        assert!(message.contains("already holds 256 take lanes"), "{message}");
        assert!(!refused_path.exists());
        drop(studio);
    }

    #[test]
    fn loop_overflow_warning_preserves_contiguous_take_lane_prefix() {
        let rate = 48_000_u32;
        let pass_frames = 256_u64;
        let frames = 128_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "loop-fault");
        studio.project.tracks[1].armed = false;
        studio.history = ProjectHistory::new(&studio.project);
        let path = next_take_path(1).unwrap();
        let passes = LoopPasses::new(pass_frames, path.clone());
        let clock = Arc::new(CaptureClock {
            sample_rate: rate,
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        arm_capture(&clock);
        let (mut producer, mut consumer) = rtrb::RingBuffer::<StereoFrame>::new(frames + 8);
        for index in 0..frames {
            producer
                .push(StereoFrame {
                    left: index as f32 / 128.0,
                    right: -(index as f32 / 256.0),
                })
                .unwrap();
        }
        drop(producer);
        let stop = Arc::new(AtomicBool::new(false));
        let writer_stop = Arc::clone(&stop);
        let preview = Arc::new(CapturePreview::new());
        preview.set_routes(vec![ResolvedInputRoute {
            track_id: 1,
            input: Some("Resolved Loop Input".into()),
            input_id: Some("resolved-loop".into()),
            channels: Some(RecordInputChannels::Mono1),
        }]);
        let worker = spawn_wav_writer_from(
            partial_path(&path),
            move |_| consumer.pop().ok(),
            move || writer_stop.load(Ordering::Acquire),
            rate,
            2,
            Arc::clone(&preview),
            Some(Arc::clone(&clock)),
            Some(Arc::clone(&passes)),
        )
        .unwrap();
        for _ in 0..frames {
            assert!(clock.commit_frame());
        }
        clock.latch_group_fault(1, frames as u64);
        let plan = RecordingPlan {
            play_from: 0,
            start: 0,
            end: None,
            count_in: None,
            loop_pass: Some((0, pass_frames)),
            session_ticket: 0,
        };
        studio.recorder = Some(ActiveRecording {
            input_stream: None,
            #[cfg(feature = "native-pipewire")]
            native: None,
            tap: None,
            timing: Some(plan),
            stop,
            worker: Some(worker),
            dropped: Arc::new(AtomicU64::new(0)),
            path: path.clone(),
            track_id: 1,
            start_frame: 0,
            arm_frame: 0,
            armed_ns: 0,
            clock: Arc::clone(&clock),
            output_delay_frames: 0,
            calibration: None,
            preview,
            alignment: RecordingAlignment::default(),
            progress_frames: 0,
            progress_at: Instant::now(),
            passes: Some(Arc::clone(&passes)),
        });
        studio.finish_recording();
        let error = studio.error.clone().expect("loop overflow warning missing");
        assert!(error.contains("recording buffer overran on the loop take"), "{error}");
        assert!(
            error.contains("captured frames: 128; WAV extent: 128 frames; leading padding: 0; loop pass: 1; current-pass extent: 128 frames; loop length: 256 frames; folded project position: frame 128"),
            "{error}"
        );
        assert!(!error.contains("XRUN"), "{error}");
        assert!(
            studio.status.contains("common-prefix loop take"),
            "{}",
            studio.status
        );
        assert!(!studio.status.contains("0 dropped input frames"), "{}", studio.status);
        let track = studio.project.tracks.iter().find(|track| track.id == 1).unwrap();
        assert_eq!(track.record_input.as_deref(), Some("Resolved Loop Input"));
        assert_eq!(track.record_input_id.as_deref(), Some("resolved-loop"));
        assert_eq!(track.take_lanes.len(), 1);
        assert!(track.take_lanes[0].partial);
        let ClipKind::Audio(audio) = &track.take_lanes[0].take.kind else {
            panic!("audio")
        };
        assert_eq!(audio.source, path);
        assert!(path.exists());
        assert!(!partial_path(&path).exists());
        let wav = hound::WavReader::open(&path).unwrap();
        assert_eq!(wav.duration(), frames as u32);
    }

    fn private_alsa_driver_info(studio: &mut Studio) -> daw_engine::DriverInfo {
        studio.backend = Backend::Alsa;
        studio.settings.alsa_output = None;
        studio.hardware_outputs.device = None;
        studio.audio_health.pinned_output = None;
        let graph = studio.compiled_graph().expect("compiled private graph");
        let config = studio.driver_config();
        let driver = studio
            .open_playback_route(graph, &config)
            .expect("private null ALSA route");
        driver.info().clone()
    }

    fn real_timed_input_plan() -> RecordingPlan {
        RecordingPlan {
            play_from: 0,
            start: 0,
            end: None,
            count_in: None,
            loop_pass: None,
            session_ticket: 0,
        }
    }

    #[test]
    fn calibration_against_actual_acquired_output_refuses_differing_maps_before_transport_release() {
        let rate = 48_000_u32;
        let (mut studio, _dir, devices) = two_armed_audio_studio(rate, "cal-real-conflict");
        let source = devices[0].clone();
        let info = private_alsa_driver_info(&mut studio);
        assert!(!info.device_id.is_empty(), "private ALSA route must have a stable id");
        assert!(studio.hardware_outputs.master.is_none());
        let key = calibration_key_for_output(
            &source,
            InputChannelMap::Mono(0),
            &info,
            0,
            studio.buffer_frames,
        )
        .expect("private route calibration key");
        studio.settings.input_calibrations.insert(
            key.clone(),
            InputCalibration {
                measured: Some(11),
                ..InputCalibration::default()
            },
        );
        studio.settings.confirmed_input_calibrations.insert(key);
        let clock = Arc::new(CaptureClock {
            sample_rate: rate,
            ..CaptureClock::default()
        });
        let timed = TimedHardwareInput {
            clock: &clock,
            source: &source,
            channels: InputChannelMap::Mono(0),
            channel_maps: vec![InputChannelMap::Mono(0), InputChannelMap::Mono(1)],
            gate_offset: std::sync::OnceLock::new(),
        };
        studio.playhead_frame = 0;
        studio.start_playback_with_capture(
            true,
            None,
            Some((real_timed_input_plan(), Some(timed))),
        );
        assert!(!studio.playing);
        assert!(studio.driver.is_none());
        assert!(
            clock.timed_gate.get().is_none(),
            "conflicting offsets installed a timed gate / released the transport"
        );
        assert_eq!(clock.committed_frames(), 0);
        let error = studio.error.clone().expect("conflicting calibration must be reported");
        assert!(
            error.contains("different applicable input calibration offsets"),
            "{error}"
        );
    }

    #[test]
    fn matching_calibration_against_actual_output_sets_the_shared_gate_offset() {
        let rate = 48_000_u32;
        let (mut studio, _dir, devices) = two_armed_audio_studio(rate, "cal-real-match");
        let source = devices[0].clone();
        let info = private_alsa_driver_info(&mut studio);
        for map in [InputChannelMap::Mono(0), InputChannelMap::Mono(1)] {
            let key = calibration_key_for_output(&source, map, &info, 0, studio.buffer_frames)
                .expect("private route calibration key");
            studio.settings.input_calibrations.insert(
                key.clone(),
                InputCalibration {
                    measured: Some(9),
                    ..InputCalibration::default()
                },
            );
            studio.settings.confirmed_input_calibrations.insert(key);
        }
        let clock = Arc::new(CaptureClock {
            sample_rate: rate,
            ..CaptureClock::default()
        });
        let timed = TimedHardwareInput {
            clock: &clock,
            source: &source,
            channels: InputChannelMap::Mono(0),
            channel_maps: vec![InputChannelMap::Mono(0), InputChannelMap::Mono(1)],
            gate_offset: std::sync::OnceLock::new(),
        };
        studio.playhead_frame = 0;
        studio.start_playback_with_capture(
            true,
            None,
            Some((real_timed_input_plan(), Some(timed))),
        );
        assert!(studio.playing, "{:?}", studio.error);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let driver = studio.driver.as_ref().expect("acquired output driver installed");
        assert_eq!(driver.info().device_id, info.device_id);
        let gate = clock.timed_gate.get().expect("validated timed gate installed");
        assert_eq!(gate.offset, Some(9));
        studio.stop_playback();
        assert!(!studio.playing);
    }

    #[test]
    fn shared_capture_ignores_historical_calibration_and_uses_actual_acquired_output() {
        let rate = 48_000_u32;
        let (mut studio, _dir, devices) = two_armed_audio_studio(rate, "cal-real-history");
        let source = devices[0].clone();
        let info = private_alsa_driver_info(&mut studio);
        assert!(!info.device_id.is_empty());
        let historical_key = input_route_key(
            &source.id,
            InputChannelMap::Mono(0),
            "different-output",
            44_100,
            512,
            None,
        );
        studio.settings.input_calibrations.insert(
            historical_key.clone(),
            InputCalibration {
                measured: Some(7),
                ..InputCalibration::default()
            },
        );
        studio.settings.confirmed_input_calibrations.insert(historical_key);
        let clock = Arc::new(CaptureClock {
            sample_rate: rate,
            ..CaptureClock::default()
        });
        let timed = TimedHardwareInput {
            clock: &clock,
            source: &source,
            channels: InputChannelMap::Mono(0),
            channel_maps: vec![InputChannelMap::Mono(0), InputChannelMap::Mono(1)],
            gate_offset: std::sync::OnceLock::new(),
        };
        studio.playhead_frame = 0;
        studio.start_playback_with_capture(
            true,
            None,
            Some((real_timed_input_plan(), Some(timed))),
        );
        assert!(studio.playing, "{:?}", studio.error);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let gate = clock.timed_gate.get().expect("timed gate installed");
        assert_eq!(gate.offset, None, "unrelated historical calibration leaked into the gate");
        studio.stop_playback();
        assert!(!studio.playing);
    }

    #[test]
    fn recording_controls_distinguish_active_finalizing_and_queued_dispatch() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "control-state");
        studio.project.tracks[1].armed = false;
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let path = next_take_path(1).unwrap();
        let _clock = install_blocked_active_take(&mut studio, &path, rate, 64, Arc::clone(&gate), None);
        studio.playing = false;
        studio.error = None;
        let active = studio.transport_record_control();
        assert_eq!(active.icon, "■");
        assert!(active.on);
        assert!(active.help.contains("stop and keep"));
        let (label, help, enabled) = studio.empty_audio_track_record_control(studio.selected_track.unwrap());
        assert_eq!(label, "■ stop recording and keep take");
        assert!(enabled);
        assert!(help.contains("stop"));
        // Active capture dispatches Stop/finalization, not queueing.
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        assert!(!studio.recorder.as_ref().unwrap().preview.has_queued());
        let finalizing = studio.transport_record_control();
        assert_eq!(finalizing.icon, "●");
        assert!(!finalizing.on);
        assert!(finalizing.help.starts_with("queue the next take"));
        assert!(!finalizing.help.contains("stop and keep"));
        let (label, help, enabled) = studio.empty_audio_track_record_control(studio.selected_track.unwrap());
        assert_eq!(label, "finishing take…");
        assert!(!enabled);
        assert!(help.contains("queue another take"));
        // The top key now advertises and dispatches queueing, not Stop.
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        let queued = studio.transport_record_control();
        assert_eq!(queued.icon, "●");
        assert!(queued.on);
        assert!(queued.help.starts_with("record queued:"));
        let (label, help, enabled) = studio.empty_audio_track_record_control(studio.selected_track.unwrap());
        assert_eq!(label, "record queued");
        assert!(!enabled);
        assert!(help.contains("queued"));
        // Another press keeps the one intent and never joins the blocked writer.
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        studio.finish_recording();
        assert!(!studio.recorder.as_ref().unwrap().preview.has_queued());
        release_blocked_gate(&gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "control-state finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
    }

    #[cfg(feature = "native-pipewire")]
    #[test]
    fn native_pipewire_stop_accepts_bounded_reader_drain_in_take() {
        let clock = CaptureClock::default();
        assert!(clock.commit_frame());
        assert!(clock.commit_frame());
        clock.request_stop();
        assert_eq!(clock.committed_frames(), 2);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), 2);
        assert!(clock.is_stopped());
        assert!(!clock.commit_frame(), "ordinary post-stop commits remain rejected");
        // The native writer drains the reader's bounded published_end after
        // Stop through the dedicated drain counter, then tightens the endpoint.
        for _ in 0..3 {
            clock.record_native_drained_frame();
        }
        assert_eq!(clock.committed_frames(), 5);
        assert!(clock.is_stopped());
        clock.finish_native_drain();
        assert_eq!(clock.end_frame.load(Ordering::Acquire), 5);
    }


    struct PublicationGateGuard {
        previous: Option<(PathBuf, PublicationTestGate)>,
        gate: PublicationTestGate,
        _serial: std::sync::MutexGuard<'static, ()>,
    }

    impl PublicationGateGuard {
        fn new(path: &Path) -> (Self, PublicationTestGate) {
            let serial = TEST_PUBLICATION_GATE_SERIAL
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let gate: PublicationTestGate =
                Arc::new((Mutex::new(false), std::sync::Condvar::new()));
            let previous = TEST_PUBLICATION_GATE
                .lock()
                .unwrap()
                .replace((path.to_path_buf(), Arc::clone(&gate)));
            (
                Self {
                    previous,
                    gate: Arc::clone(&gate),
                    _serial: serial,
                },
                gate,
            )
        }

        fn release(&self) {
            let (lock, cvar) = &*self.gate;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
    }

    impl Drop for PublicationGateGuard {
        fn drop(&mut self) {
            self.release();
            *TEST_PUBLICATION_GATE.lock().unwrap() = self.previous.take();
        }
    }

    fn install_private_alsa_driver(studio: &mut Studio) {
        studio.backend = Backend::Alsa;
        studio.settings.alsa_output = None;
        studio.hardware_outputs.device = None;
        studio.audio_health.pinned_output = None;
        let graph = studio.compiled_graph().expect("compiled private graph");
        let config = studio.driver_config();
        let driver = studio
            .open_playback_route(graph, &config)
            .expect("private null ALSA output");
        studio.driver = Some(driver);
    }

    #[test]
    fn device_failure_before_stop_reports_interruption_and_ignores_teardown_errors() {
        let teardown_clock = CaptureClock::default();
        assert!(teardown_clock.commit_frame());
        teardown_clock.request_stop();
        teardown_clock.begin_teardown();
        teardown_clock.note_device_failure();
        assert!(!teardown_clock.failed.load(Ordering::Acquire));
        assert_eq!(teardown_clock.fault_kind(), None);
        assert_eq!(teardown_clock.end_frame.load(Ordering::Acquire), 1);

        let rate = 48_000_u32;
        let frames = 128_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "device-fail-stop");
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = true;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
        let mut sink = take_fake_fanout_sink();
        let (left, right, bytes) = fixture_bytes(rate, 1, frames);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        assert_eq!(clock.committed_frames(), frames as u64);
        // Backend reports device loss before the next active-recording poll.
        clock.note_device_failure();
        assert_eq!(clock.fault_kind(), Some(CaptureFaultKind::DeviceFailure));
        assert_eq!(clock.fault_frame.load(Ordering::Acquire), frames as u64);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), frames as u64);
        // A recovered callback cannot append past the latched prefix.
        pulseaudio::RecordSink::write(&mut sink, &constant_stereo_bytes(frames, 0.5, -0.5));
        assert_eq!(clock.committed_frames(), frames as u64);
        drop(sink);
        // Stop reaches the UI before an active poll observes `failed`.
        studio.stop_playback();
        assert!(studio.recorder_is_finalizing());
        assert!(!studio.playing);
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "device failure finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        let error = studio.error.clone().expect("device failure must be reported");
        assert!(
            error.contains("capture device/backend failure stopped the group; captured frames: 128"),
            "{error}"
        );
        assert!(error.contains("queued recording canceled"), "{error}");
        assert!(studio.status.contains("queued recording canceled"), "{}", studio.status);
        assert_eq!(studio.history.undo_len(), 1);
        for (index, track) in studio.project.tracks.iter().enumerate() {
            assert_eq!(track.clips.len(), 1);
            let ClipKind::Audio(audio) = &track.clips[0].kind else {
                panic!("audio")
            };
            let bits = read_mono_bits(&audio.source, rate);
            assert_eq!(bits.len(), frames);
            let expected = if index == 0 { &left } else { &right };
            assert_eq!(bits[0], expected[0].to_bits());
            assert_eq!(bits[frames - 1], expected[frames - 1].to_bits());
        }
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn queued_playing_restart_does_not_override_later_explicit_seek() {
        let rate = 48_000_u32;
        let frames = 1024_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "queued-seek");
        let fanout = FakeFanoutGuard::enable().enable_transport();
        install_private_alsa_driver(&mut studio);
        studio.playing = true;
        studio.playhead_frame = 1234;
        studio
            .driver
            .as_ref()
            .unwrap()
            .telemetry()
            .project_frame
            .store(1234, Ordering::Relaxed);
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, frames);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        studio.toggle_recording();
        let first = studio
            .recorder
            .as_ref()
            .unwrap()
            .preview
            .control
            .lock()
            .unwrap()
            .queued
            .clone()
            .expect("queued intent");
        assert_eq!(first.cursor_frame, 1234);
        assert!(first.was_playing);
        let revision = studio.transport_context_revision;
        // Explicit user seek while the playing take drains cancels the queued
        // intent instead of letting publication restore the old cursor.
        studio.seek_to_frame(2468);
        assert_eq!(
            studio.transport_context_revision,
            revision.wrapping_add(1)
        );
        assert_eq!(studio.playhead_frame, 2468);
        assert_eq!(studio.pending_arrangement_seek, Some(2468));
        assert!(
            !studio.recorder.as_ref().unwrap().preview.has_queued(),
            "explicit seek must cancel the queued recording intent"
        );
        assert!(studio.error.is_none(), "{:?}", studio.error);
        // A new Record press after the seek queues a fresh intent at the new
        // transport context and must start there.
        studio.toggle_recording();
        let second = studio
            .recorder
            .as_ref()
            .unwrap()
            .preview
            .control
            .lock()
            .unwrap()
            .queued
            .clone()
            .expect("replacement queued intent");
        assert_eq!(second.cursor_frame, 2468);
        assert!(second.was_playing);
        assert_eq!(second.transport_revision, studio.transport_context_revision);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !(studio.recorder.is_some() && !studio.recorder_is_finalizing()) {
            studio.poll_recording_input();
            assert!(
                Instant::now() < deadline,
                "queued seek restart timed out: {:?} {}",
                studio.error,
                studio.status
            );
            if studio.recorder.is_none() && studio.error.is_some() {
                panic!("queued seek restart failed: {:?}", studio.error);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.playing);
        assert_eq!(studio.error, None);
        assert_eq!(studio.playhead_frame, 2468);
        assert_eq!(studio.recorder.as_ref().unwrap().start_frame, 2468);
        assert_eq!(
            studio.project.tracks.iter().map(|track| track.clips.len()).sum::<usize>(),
            2
        );
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn return_cancels_queued_playing_intent_immediately() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "queued-return");
        studio.project.tracks[1].armed = false;
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let path = next_take_path(1).unwrap();
        let _clock = install_blocked_active_take(&mut studio, &path, rate, 64, Arc::clone(&gate), None);
        studio.playing = true;
        studio.playhead_frame = 1234;
        studio.error = None;
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        assert_eq!(studio.return_to_start_action(), Some("refresh"));
        assert_eq!(studio.playhead_frame, 0);
        assert!(
            !studio.recorder.as_ref().unwrap().preview.has_queued(),
            "Return must cancel the queued playing intent immediately"
        );
        assert!(studio.recorder_is_finalizing());
        release_blocked_gate(&gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "return finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        assert_eq!(studio.project.tracks[1].clips.len(), 0);
    }

    #[test]
    fn async_publication_prep_is_off_ui_thread_and_keeps_ui_responsive() {
        let rate = 48_000_u32;
        let frames = 256_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "publication-gate");
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = true;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let path = studio.recorder.as_ref().unwrap().path.clone();
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, frames);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        let (gate, _state) = PublicationGateGuard::new(&path);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        std::thread::sleep(Duration::from_millis(40));
        let started = Instant::now();
        studio.poll_recording_input();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(150),
            "publication preparation blocked the UI thread: {elapsed:?}"
        );
        assert!(
            studio.recorder_is_finalizing(),
            "file verification/publication must remain in the worker"
        );
        assert!(studio.project.tracks.iter().all(|track| track.clips.is_empty()));
        assert!(!path.exists(), "worker gate prevented final-path publication");
        assert!(partial_path(&path).exists(), "partial remains while publication waits");
        assert!(!studio.media.contains_key(&path));
        gate.release();
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "gated publication timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(path.exists());
        assert!(!partial_path(&path).exists());
        assert!(studio.media.contains_key(&path));
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 1);
        }
        assert_eq!(studio.history.undo_len(), 1);
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn async_publication_cache_lock_contention_does_not_block_ui() {
        let rate = 48_000_u32;
        let frames = 512_usize;
        let (mut studio, dir, _devices) = two_armed_audio_studio(rate, "publication-cache");
        let cache = dir.dir.join("media-cache");
        studio.media_loader = MediaLoader::new(cache.clone(), true);
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = false;
        studio.playhead_frame = 0;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, frames);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "first cache publication timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let locks: Vec<PathBuf> = fs::read_dir(&cache)
            .unwrap()
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                (path.extension().and_then(|ext| ext.to_str()) == Some("lock"))
                    .then_some(path)
            })
            .collect();
        assert!(!locks.is_empty(), "first take must create cache lock files");
        let held: Vec<fs::File> = locks
            .iter()
            .map(|path| {
                let file = fs::File::open(path).unwrap();
                file.lock().unwrap();
                file
            })
            .collect();
        // Same fixture content and format on the second pass contends on the
        // same cache lock path as the first pass.
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        std::thread::sleep(Duration::from_millis(50));
        let started = Instant::now();
        studio.poll_recording_input();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(150),
            "cache lock contention blocked the UI thread: {elapsed:?}"
        );
        assert!(
            studio.recorder_is_finalizing(),
            "worker must remain blocked on the contended cache lock"
        );
        assert_eq!(
            studio.project.tracks.iter().map(|track| track.clips.len()).sum::<usize>(),
            2,
            "second pass must not be committed while its cache lock is held"
        );
        assert!(studio.error.is_none(), "{:?}", studio.error);
        drop(held);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "contended cache publication timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 2);
        }
        assert_eq!(studio.history.undo_len(), 2);
        drop(studio);
        drop(fanout);
        drop(dir);
    }

    #[test]
    fn shared_jack_capture_rejects_incompatible_saved_routes_and_restores_compatible_ones() {
        let rate = 48_000_u32;
        let source = CaptureSource {
            id: cpal::DeviceId::new(cpal::HostId::Jack, "input"),
            label: "JACK capture (stereo)".into(),
            channels: 2,
        };
        let setup = |tag: &str| {
            let (mut studio, dir, _devices) = two_armed_audio_studio(rate, tag);
            for track in &mut studio.project.tracks {
                track.record_input_id = Some(source.saved_id().into_owned());
                track.record_input = Some(source.label.clone());
                track.armed = true;
            }
            studio.history = ProjectHistory::new(&studio.project);
            studio.capture_devices = Some((Instant::now(), Ok(vec![source.clone()])));
            (studio, dir)
        };
        let (mut studio, _dir) = setup("jack-shared-conflict");
        let left = JackRoute::from_channel_peers(&[
            vec!["system:capture_1".into()],
            vec!["system:capture_2".into()],
        ]);
        let right = JackRoute::from_channel_peers(&[
            vec!["system:capture_2".into()],
            vec!["system:capture_1".into()],
        ]);
        studio.audio_health.jack_capture_to_restore.insert(1, left.clone());
        studio.audio_health.jack_capture_to_restore.insert(2, right);
        let fanout = FakeFanoutGuard::enable().enable_transport();
        let before = studio.project.clone();
        studio.playing = false;
        studio.toggle_recording();
        assert!(studio.recorder.is_none());
        let error = studio.error.clone().expect("incompatible JACK routes must be rejected");
        assert!(error.contains("different saved JACK capture patch mappings"), "{error}");
        assert!(fanout.events().is_empty(), "rejected before opening shared stream: {:?}", fanout.events());
        assert_eq!(studio.project, before);
        assert!(studio.audio_health.jack_capture_to_restore.contains_key(&1));
        assert!(studio.audio_health.jack_capture_to_restore.contains_key(&2));
        drop(studio);
        drop(fanout);

        let (mut studio, _dir) = setup("jack-shared-compatible");
        let compatible = JackRoute::from_channel_peers(&[
            vec!["system:capture_1".into()],
            vec!["system:capture_2".into()],
        ]);
        studio.audio_health.jack_capture_to_restore.insert(1, compatible.clone());
        studio.audio_health.jack_capture_to_restore.insert(2, compatible);
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = false;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        assert!(studio.error.is_none());
        assert_eq!(
            studio.audio_health.jack_capture_to_restore.len(),
            2,
            "compatible saved routes remain owned by both lanes after restoration"
        );
        assert_eq!(
            fanout.jack_restores(),
            vec![vec![
                vec!["system:capture_1".to_string()],
                vec!["system:capture_2".to_string()],
            ]]
        );
        assert!(fanout.events().contains(&"open"));
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn shared_jack_route_survives_consecutive_takes_and_failed_preflight() {
        let rate = 48_000_u32;
        let source = CaptureSource {
            id: cpal::DeviceId::new(cpal::HostId::Jack, "input"),
            label: "JACK capture (stereo)".into(),
            channels: 2,
        };
        let expected = vec![
            vec!["system:capture_1".to_string(), "manual:left".to_string()],
            vec!["system:capture_2".to_string(), "manual:right".to_string()],
        ];
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "jack-route-durable");
        for track in &mut studio.project.tracks {
            track.record_input_id = Some(source.saved_id().into_owned());
            track.record_input = Some(source.label.clone());
            track.armed = true;
        }
        studio.history = ProjectHistory::new(&studio.project);
        studio.capture_devices = Some((Instant::now(), Ok(vec![source.clone()])));
        let route = JackRoute::from_channel_peers(&expected);
        studio.audio_health.jack_capture_to_restore.insert(1, route.clone());
        studio.audio_health.jack_capture_to_restore.insert(2, route);
        let fanout = FakeFanoutGuard::enable().enable_transport();
        let finish_take = |studio: &mut Studio| {
            let mut sink = take_fake_fanout_sink();
            let (_, _, bytes) = fixture_bytes(rate, 1, 128);
            pulseaudio::RecordSink::write(&mut sink, &bytes);
            drop(sink);
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some() {
                studio.poll_recording_input();
                assert!(Instant::now() < deadline, "JACK take finalization timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{:?}", studio.error);
            for track_id in [1_u64, 2] {
                assert_eq!(
                    studio
                        .audio_health
                        .jack_capture_to_restore
                        .get(&track_id)
                        .map(JackRoute::peer_channels),
                    Some(expected.clone()),
                    "lane {track_id} lost its saved JACK mapping after Stop"
                );
            }
        };

        for take in 1..=2 {
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "take {take}: {:?}", studio.error);
            assert_eq!(fanout.jack_restores().len(), take);
            assert_eq!(fanout.jack_restores().last().unwrap(), &expected);
            finish_take(&mut studio);
        }

        let _prepare_failure = FakeFanoutGuard::enable()
            .enable_transport()
            .fail_next_prepare("simulated writer preparation failure");
        let before = studio.project.clone();
        let restores = TEST_JACK_RESTORE_EVENTS.with(|events| events.borrow().len());
        studio.toggle_recording();
        assert!(studio.recorder.is_none());
        let error = studio.error.clone().expect("prepare failure must be reported");
        assert!(error.contains("simulated writer preparation failure"), "{error}");
        assert_eq!(studio.project, before);
        assert_eq!(fanout.jack_restores().len(), restores + 1);
        assert_eq!(fanout.jack_restores().last().unwrap(), &expected);
        for track_id in [1_u64, 2] {
            assert_eq!(
                studio
                    .audio_health
                    .jack_capture_to_restore
                    .get(&track_id)
                    .map(JackRoute::peer_channels),
                Some(expected.clone()),
                "failed preflight discarded lane {track_id}'s JACK mapping"
            );
        }
        drop(_prepare_failure);

        let _restore_failure = FakeFanoutGuard::enable()
            .enable_transport()
            .fail_next_jack_restore("previous JACK peer is still missing");
        studio.toggle_recording();
        assert!(studio.recorder.is_none());
        let error = studio.error.clone().expect("restore failure must be reported");
        assert!(error.contains("previous JACK peer is still missing"), "{error}");
        for track_id in [1_u64, 2] {
            assert_eq!(
                studio
                    .audio_health
                    .jack_capture_to_restore
                    .get(&track_id)
                    .map(JackRoute::peer_channels),
                Some(expected.clone()),
                "failed restore discarded lane {track_id}'s JACK mapping"
            );
        }
        drop(_restore_failure);

        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "retry after failures: {:?}", studio.error);
        assert_eq!(fanout.jack_restores().last().unwrap(), &expected);
        finish_take(&mut studio);
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn queued_jack_restart_rejects_changed_peer_mapping() {
        let rate = 48_000_u32;
        let source = CaptureSource {
            id: cpal::DeviceId::new(cpal::HostId::Jack, "input"),
            label: "JACK capture (stereo)".into(),
            channels: 2,
        };
        let expected = vec![
            vec!["system:capture_1".to_string()],
            vec!["system:capture_2".to_string()],
        ];
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "jack-queue-change");
        for track in &mut studio.project.tracks {
            track.record_input_id = Some(source.saved_id().into_owned());
            track.record_input = Some(source.label.clone());
            track.armed = true;
        }
        studio.history = ProjectHistory::new(&studio.project);
        studio.capture_devices = Some((Instant::now(), Ok(vec![source.clone()])));
        let route = JackRoute::from_channel_peers(&expected);
        studio.audio_health.jack_capture_to_restore.insert(1, route.clone());
        studio.audio_health.jack_capture_to_restore.insert(2, route);
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, 128);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        studio.toggle_recording();
        let queued = studio
            .recorder
            .as_ref()
            .unwrap()
            .preview
            .control
            .lock()
            .unwrap()
            .queued
            .clone()
            .expect("queued intent");
        assert_eq!(queued.targets.len(), 2);
        assert!(queued.targets.iter().all(|target| target.jack_peers.as_ref() == Some(&expected)));
        let changed = JackRoute::from_channel_peers(&[
            vec!["system:capture_2".into()],
            vec!["system:capture_1".into()],
        ]);
        studio.audio_health.jack_capture_to_restore.insert(1, changed.clone());
        studio.audio_health.jack_capture_to_restore.insert(2, changed);
        let restores_before = fanout.jack_restores().len();
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "queued JACK finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        let error = studio.error.clone().expect("changed JACK route must cancel queued take");
        assert!(error.contains("saved JACK capture route"), "{error}");
        assert!(error.contains("queued recording canceled"), "{error}");
        assert!(studio.status.contains("queued recording canceled"), "{}", studio.status);
        assert!(studio.recorder.is_none());
        assert_eq!(
            fanout.jack_restores().len(),
            restores_before,
            "queued take must not reopen with a changed JACK mapping"
        );
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn capture_warning_survives_fallback_restart_and_vetoes_queued_restart() {
        let rate = 48_000_u32;
        let frames = 128_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "warning-restart");
        let fanout = FakeFanoutGuard::enable();
        install_private_alsa_driver(&mut studio);
        studio.playing = true;
        studio.playhead_frame = 1234;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, frames);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        clock.note_xrun();
        studio.poll_recording_input();
        assert!(studio.recorder_is_finalizing());
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        // Force the post-publication edit path to fall back to a full playback
        // restart, whose successful apply_error clears self.error.
        studio.playback_view = View::Session;
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(
                Instant::now() < deadline,
                "queued take restarted despite capture warning: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some() {
            studio.poll_publication_live_rebuild();
            assert!(Instant::now() < deadline, "deferred fallback restart timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        let error = studio.error.clone().expect("capture warning must survive restart");
        assert!(error.contains("input XRUN/discontinuity stopped the group"), "{error}");
        assert!(error.contains("queued recording canceled"), "{error}");
        assert!(studio.status.contains("queued recording canceled"), "{}", studio.status);
        assert!(studio.playing, "fallback playback restart should succeed");
        assert!(studio.driver.is_some(), "fallback restart should install output");
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 1);
        }
        assert_eq!(studio.history.undo_len(), 1);
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn failed_no_arm_record_start_leaves_project_dirty_and_history_unchanged() {
        let rate = 48_000_u32;
        for case in ["selected_audio", "new_audio", "selected_midi"] {
            let mut studio = Studio::with_sample_rate(rate);
            studio.project = Project::new("No arm preflight", Tempo::from_bpm(120.0).unwrap());
            studio.project.metronome_enabled = false;
            studio.view = View::Arrangement;
            studio.playback_view = View::Arrangement;
            studio.next_id = 100;
            studio.settings.preferred_sample_rate = Some(rate);
            studio.project.tracks = match case {
                "selected_audio" => vec![Track::new(1, "Audio 1", TrackKind::Audio)],
                "new_audio" => Vec::new(),
                _ => vec![Track::new(1, "Keys", TrackKind::Midi)],
            };
            studio.selected_track = (case != "new_audio").then_some(1);
            studio.history = ProjectHistory::new(&studio.project);
            studio.capture_devices = Some((
                Instant::now(),
                Err("simulated input discovery failure".into()),
            ));
            let _transport = TestTransportGuard::enable();
            studio.playing = true;
            let before = studio.project.clone();
            let dirty = studio.dirty;
            let next_id = studio.next_id;
            let selected = studio.selected_track;
            let status = studio.status.clone();
            studio.error = None;
            studio.toggle_recording();
            assert!(studio.recorder.is_none(), "{case}");
            assert!(studio.midi_take.is_none(), "{case}");
            assert_eq!(studio.project, before, "{case}: project mutated on failed start");
            assert_eq!(studio.dirty, dirty, "{case}: dirty state mutated on failed start");
            assert_eq!(studio.next_id, next_id, "{case}: next_id mutated on failed start");
            assert_eq!(studio.selected_track, selected, "{case}: selection mutated on failed start");
            assert_eq!(studio.status, status, "{case}: status mutated on failed start");
            assert!(
                studio.project.tracks.iter().all(|track| !track.armed),
                "{case}: shortcut arm survived failed preflight"
            );
            assert_eq!(studio.history.undo_len(), 0, "{case}: History mutated on failed start");
            let error = studio.error.clone().expect("failed record start must report an error");
            match case {
                "selected_midi" => assert!(
                    error.contains("midi port") || error.contains("keyboard"),
                    "{case}: {error}"
                ),
                _ => assert!(error.contains("simulated input discovery failure"), "{case}: {error}"),
            }
        }
    }

    #[test]
    fn capture_fault_reports_captured_wav_and_absolute_project_positions_with_padding() {
        let rate = 48_000_u32;
        let frames = 256_usize;
        let padding = 7_u64;
        let start_frame = 96_000_u64;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "fault-position");
        studio.project.tracks[1].armed = false;
        studio.history = ProjectHistory::new(&studio.project);
        let path = next_take_path(1).unwrap();
        let mut manual = ManualCapture::new(
            std::slice::from_ref(&path),
            &[(1, InputChannelMap::Mono(0))],
            2,
            rate,
            frames + 64,
        );
        manual.clock.timed_first_offset.store(padding, Ordering::Release);
        let (_, _, bytes) = fixture_bytes(rate, 1, frames);
        manual.feed_blocks(&bytes, &[128, 129], 0);
        manual.clock.latch_group_fault(1, frames as u64);
        manual.install_at(&mut studio, start_frame, None);
        let plan = RecordingPlan {
            play_from: start_frame,
            start: start_frame,
            end: None,
            count_in: None,
            loop_pass: None,
            session_ticket: 0,
        };
        studio.recorder.as_mut().unwrap().timing = Some(plan);
        studio.finish_recording();
        let error = studio.error.clone().expect("capture fault must be reported");
        assert!(error.contains("recording buffer overran on 'Rhythm'"), "{error}");
        assert!(error.contains("captured frames: 256"), "{error}");
        assert!(error.contains("WAV extent: 263 frames"), "{error}");
        assert!(error.contains("leading padding: 7"), "{error}");
        assert!(
            error.contains(&format!(
                "project position: frame {}",
                start_frame + padding + frames as u64
            )),
            "{error}"
        );
        assert!(
            studio.status.contains("7 leading frames filled with silence"),
            "{}",
            studio.status
        );
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        assert_eq!(read_mono_bits(&path, rate).len(), frames + padding as usize);
        drop(studio);
    }

    #[test]
    fn watchdog_stall_latches_interruption_and_vetoes_queued_restart_after_ui_error_clears() {
        let rate = 48_000_u32;
        let frames = 128_usize;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "watchdog-stall");
        studio.backend = Backend::Alsa;
        studio.settings.alsa_output = None;
        studio.hardware_outputs.device = None;
        studio.audio_health.pinned_output = None;
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = false;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let path = studio.recorder.as_ref().unwrap().path.clone();
        let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
        let (gate, _state) = PublicationGateGuard::new(&path);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, frames);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        assert_eq!(clock.committed_frames(), frames as u64);
        {
            let recording = studio.recorder.as_mut().unwrap();
            recording.progress_frames = frames as u64;
            recording.progress_at = Instant::now() - CAPTURE_STALL_TIMEOUT - Duration::from_millis(20);
        }
        studio.poll_recording_input();
        assert_eq!(clock.fault_kind(), Some(CaptureFaultKind::Stalled));
        assert_eq!(
            clock.fault_metrics().map(|metrics| metrics.captured_frames),
            Some(frames as u64)
        );
        assert!(studio.recorder_is_finalizing());
        let stall_error = studio.error.clone().expect("watchdog must report interruption");
        assert!(stall_error.contains("stopped delivering frames"), "{stall_error}");
        // Return requests a deferred monitor refresh; while the finalizer is
        // still draining it must stay scheduled rather than compiling now.
        let before_compiles = studio.graph_compiles;
        assert_eq!(studio.return_to_start_action(), Some("refresh"));
        studio.menu_action(Some("refresh"));
        assert!(studio.error.is_some(), "deferred refresh must not clear the warning yet");
        assert_eq!(
            studio.graph_compiles, before_compiles,
            "Return compiled during finalization"
        );
        assert!(studio.driver.is_none(), "monitor driver built before finalizer retired");
        assert!(matches!(
            studio.deferred_publication_refresh,
            Some(DeferredPublicationRefresh::Monitor)
        ));
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        gate.release();
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some()
            || studio.publication_rebuild_job.is_some()
            || studio.deferred_publication_refresh.is_some()
        {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "watchdog finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.driver.is_some(), "deferred monitor refresh did not complete");
        let error = studio.error.clone().expect("durable watchdog warning missing");
        assert!(error.contains("capture watchdog stopped the group"), "{error}");
        assert!(error.contains("input stopped delivering audio"), "{error}");
        assert!(error.contains("captured frames: 128"), "{error}");
        assert!(error.contains("queued recording canceled"), "{error}");
        assert!(studio.status.contains("queued recording canceled"), "{}", studio.status);
        assert!(studio.recorder.is_none(), "queued take restarted after watchdog interruption");
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 1);
        }
        assert_eq!(studio.history.undo_len(), 1);
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn failed_automatic_arm_keeps_live_monitor_silent_and_empty_detail_transaction_clean() {
        let rate = 48_000_u32;
        let build = |tag: &str| {
            let mut studio = Studio::with_sample_rate(rate);
            studio.project = Project::new(tag, Tempo::from_bpm(120.0).unwrap());
            studio.project.metronome_enabled = false;
            studio.view = View::Arrangement;
            studio.playback_view = View::Arrangement;
            studio.next_id = 100;
            let mut track = Track::new(1, "Mic", TrackKind::Audio);
            track.record_input_id = Some("missing-input".into());
            track.record_input = Some("Missing Input".into());
            studio.project.tracks = vec![track];
            studio.selected_track = Some(1);
            studio.history = ProjectHistory::new(&studio.project);
            studio.capture_devices = Some((
                Instant::now(),
                Err("simulated input discovery failure".into()),
            ));
            studio
        };
        let render_monitor_peak = |studio: &mut Studio| -> f32 {
            let monitor = Arc::clone(
                studio
                    .track_monitors
                    .entry(1)
                    .or_insert_with(|| Arc::new(RecordingMonitor::new())),
            );
            let mut graph = studio.compiled_graph().unwrap();
            let mut peak = 0.0_f32;
            for frame in 0..512_u64 {
                monitor.write(StereoFrame { left: 0.5, right: 0.5 });
                peak = peak.max(graph.render_midi_frame(frame).left.abs());
            }
            peak
        };

        // Toolbar/selected-track shortcut with a live output graph.
        let mut studio = build("Failed auto arm");
        install_private_alsa_driver(&mut studio);
        TEST_MONITOR_GAINS.with(|gains| gains.borrow_mut().clear());
        let before = studio.project.clone();
        let dirty = studio.dirty;
        let undo = studio.history.undo_len();
        let status = studio.status.clone();
        studio.toggle_recording();
        assert!(studio.recorder.is_none());
        assert!(studio.error.as_deref().is_some_and(|error| error.contains("simulated input discovery failure")));
        assert_eq!(studio.project, before);
        assert_eq!(studio.dirty, dirty);
        assert_eq!(studio.history.undo_len(), undo);
        assert_eq!(studio.status, status);
        assert!(!studio.project.tracks[0].armed);
        let gains = TEST_MONITOR_GAINS.with(|gains| gains.borrow().clone());
        assert!(
            gains.iter().all(|&(track, gain)| track != 1 || gain <= 0.0),
            "failed auto-arm ramped the live monitor: {gains:?}"
        );
        assert_eq!(render_monitor_peak(&mut studio), 0.0, "monitor graph is audible");
        drop(studio);

        // Empty audio-track detail action routes through the same transaction.
        let mut studio = build("Failed empty detail arm");
        install_private_alsa_driver(&mut studio);
        TEST_MONITOR_GAINS.with(|gains| gains.borrow_mut().clear());
        assert!(studio.empty_audio_track_record_control(studio.selected_track.unwrap()).2);
        let before = studio.project.clone();
        let dirty = studio.dirty;
        let undo = studio.history.undo_len();
        let status = studio.status.clone();
        studio.record_empty_audio_track_action(1);
        assert!(studio.recorder.is_none());
        assert!(studio.error.as_deref().is_some_and(|error| error.contains("simulated input discovery failure")));
        assert_eq!(studio.project, before);
        assert_eq!(studio.dirty, dirty);
        assert_eq!(studio.history.undo_len(), undo);
        assert_eq!(studio.status, status);
        assert!(!studio.project.tracks[0].armed);
        let gains = TEST_MONITOR_GAINS.with(|gains| gains.borrow().clone());
        assert!(
            gains.iter().all(|&(track, gain)| track != 1 || gain <= 0.0),
            "empty-track detail action ramped the live monitor: {gains:?}"
        );
        assert_eq!(render_monitor_peak(&mut studio), 0.0, "monitor graph is audible");
        drop(studio);
    }

    #[test]
    fn publication_live_rebuild_demotes_media_off_ui_while_cache_lock_is_held() {
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) = two_armed_audio_studio(rate, "publication-demote");
        let source = dir.dir.join("resident-source.wav");
        {
            let mut wav = hound::WavWriter::create(
                &source,
                hound::WavSpec {
                    channels: 2,
                    sample_rate: rate,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                },
            )
            .unwrap();
            for index in 0..160_000_i32 {
                let left = (index % 2000) as i16 - 1000;
                wav.write_sample(left).unwrap();
                wav.write_sample(-left / 2).unwrap();
            }
            wav.finalize().unwrap();
        }
        let cache = dir.dir.join("publication-demote-cache");
        studio.media_loader = MediaLoader::new(cache.clone(), true);
        studio.decode_cached(&source).unwrap();
        assert!(matches!(studio.media[&source].asset.as_ref(), AudioAsset::Resident(_)));
        let mut media_track = Track::new(3, "Resident", TrackKind::Audio);
        media_track.clips.push(Clip {
            id: 90,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Audio(AudioClip::new(source.clone())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks.push(media_track);
        studio.history = ProjectHistory::new(&studio.project);
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.settings.media_budget_mb = 1;
        let lock_path = fs::read_dir(&cache)
            .unwrap()
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                (path.extension().and_then(|ext| ext.to_str()) == Some("lock")).then_some(path)
            })
            .next()
            .expect("resident media created a cache lock");
        let held = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        held.lock().unwrap();

        let fanout = FakeFanoutGuard::enable();
        studio.playing = true;
        studio.playback_view = View::Arrangement;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, 128);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        let before_compiles = studio.graph_compiles;
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        // Queue the next take immediately while publication is still finalizing.
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "publication blocked the UI thread: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "publication finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(
            studio.pending_queued_resume.is_some(),
            "queued take must remain pending until media preparation completes"
        );
        assert!(studio.status.contains("preparing playback media"), "{}", studio.status);
        assert!(
            studio.publication_rebuild_job.is_some(),
            "background graph media preparation was not scheduled"
        );
        assert!(matches!(studio.media[&source].asset.as_ref(), AudioAsset::Resident(_)));
        assert_eq!(studio.graph_compiles, before_compiles, "queued take compiled without prepared media");
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 1, "only the first pass is committed");
        }
        std::thread::sleep(Duration::from_millis(30));
        let started = Instant::now();
        studio.poll_publication_live_rebuild();
        assert!(
            started.elapsed() < Duration::from_millis(150),
            "contended cache lock blocked the UI thread: {:?}",
            started.elapsed()
        );
        assert!(studio.publication_rebuild_job.is_some(), "worker should be blocked on the cache lock");
        assert!(matches!(studio.media[&source].asset.as_ref(), AudioAsset::Resident(_)));
        assert_eq!(studio.graph_compiles, before_compiles);
        assert!(studio.pending_queued_resume.is_some());

        drop(held);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !(studio.recorder.is_some() && !studio.recorder_is_finalizing()) {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(300),
                "prepared live rebuild blocked the UI thread: {:?}",
                started.elapsed()
            );
            assert!(
                Instant::now() < deadline,
                "queued restart after media preparation timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.pending_queued_resume.is_none());
        assert!(studio.publication_rebuild_job.is_none());
        assert!(matches!(studio.media[&source].asset.as_ref(), AudioAsset::Streamed(_)));
        assert!(studio.media_retained_bytes().unwrap() <= studio.settings.media_budget_bytes());
        assert!(studio.graph_compiles > before_compiles, "live graph did not refresh");
        assert!(studio.playing);
        assert!(studio.driver.is_some());
        assert!(studio.media_transport.is_some());
        assert!(studio.prepared_live_media_override.is_none());
        assert_eq!(studio.recorder.as_ref().unwrap().track_id, 1);
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 1);
        }
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn queued_media_preparation_cancels_on_stop_before_start() {
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) = two_armed_audio_studio(rate, "queued-media-cancel");
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "queued-cancel-stream.wav",
            80_000,
            0,
            8 * PPQ,
            None,
        );
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        clear_streamed_test_placements(&source);
        let fanout = FakeFanoutGuard::enable();
        let gate = PrepGateGuard::media(&source, 1);
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, 128);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        let before_compiles = studio.graph_compiles;
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(300),
                "queued media publication blocked the UI: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "queued media publication timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.pending_queued_resume.is_some());
        assert!(studio.publication_rebuild_job.is_some());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(
                started.elapsed() < Duration::from_millis(500),
                "queued media prep blocked the UI: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "queued media worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        studio.stop_playback();
        assert!(studio.pending_queued_resume.is_none());
        assert!(!studio.playing);
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some() {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(
                started.elapsed() < Duration::from_millis(500),
                "canceled publication poll blocked the UI: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "canceled publication job did not retire");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.recorder.is_none(), "canceled queued take started anyway");
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.graph_compiles, before_compiles);
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 1);
        }
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn queued_publication_cancellation_handlers_do_not_compile_on_ui_thread() {
        let rate = 48_000_u32;
        for case in ["stop", "pause", "home", "return"] {
            let (mut studio, _dir, _devices, source, held) =
                resident_publication_studio(rate, &format!("cancel-handler-{case}"));
            let stop_before_queue = matches!(case, "home" | "return");
            let fanout = prepare_blocked_queued_publication(&mut studio, rate, stop_before_queue);
            let _midi = (!stop_before_queue).then(ForceMidiConnectionGuard::enable);
            let before_compiles = studio.graph_compiles;
            let started = Instant::now();
            match case {
                "stop" => studio.stop_playback(),
                "pause" => studio.pause_playback(),
                "home" => {
                    let ctx = eg_test_context();
                    let _ = ctx.run(
                        egui::RawInput {
                            events: vec![egui::Event::Key {
                                key: egui::Key::Home,
                                physical_key: None,
                                pressed: true,
                                repeat: false,
                                modifiers: egui::Modifiers::NONE,
                            }],
                            ..Default::default()
                        },
                        |ctx| studio.editor_shortcuts(ctx),
                    );
                }
                "return" => {
                    assert_eq!(studio.return_to_start_action(), Some("refresh"));
                    studio.menu_action(Some("refresh"));
                }
                _ => unreachable!(),
            }
            let elapsed = started.elapsed();
            assert!(
                elapsed < Duration::from_millis(150),
                "{case}: cancellation handler blocked on synchronous media preparation: {elapsed:?}"
            );
            assert!(
                studio.pending_queued_resume.is_none(),
                "{case}: queued intent was not canceled"
            );
            assert!(studio.recorder.is_none(), "{case}: queued take started");
            assert_eq!(studio.graph_compiles, before_compiles, "{case}: compiled synchronously");
            drop(held);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some()
                || studio.deferred_publication_refresh.is_some()
                || studio.publication_rebuild_needed
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(300),
                    "{case}: deferred monitor preparation blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    Instant::now() < deadline,
                    "{case}: deferred monitor refresh timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{case}: {:?}", studio.error);
            assert!(
                studio.graph_compiles > before_compiles,
                "{case}: deferred monitor graph was not rebuilt"
            );
            assert!(studio.driver.is_some(), "{case}: monitor driver missing");
            assert!(
                matches!(studio.media[&source].asset.as_ref(), AudioAsset::Streamed(_)),
                "{case}: prepared media was not applied"
            );
            for track in &studio.project.tracks {
                assert_eq!(track.clips.len(), 1, "{case}: unexpected take clip");
            }
            drop(studio);
            drop(fanout);
        }
    }

    #[test]
    fn queued_recording_cancels_on_view_change_and_competing_session_take() {
        let rate = 48_000_u32;
        // View change while media preparation is outstanding.
        {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, "queued-context-view");
            let source = add_streamed_test_clip(
                &mut studio,
                &dir.dir,
                rate,
                "context-view-stream.wav",
                80_000,
                0,
                8 * PPQ,
                None,
            );
            studio.settings.media_budget_mb = 512;
            install_private_alsa_driver(&mut studio);
            studio.start_playback();
            assert!(studio.playing, "{:?}", studio.error);
            let fanout = FakeFanoutGuard::enable();
            let gate = PrepGateGuard::media(&source, 1);
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "{:?}", studio.error);
            let mut sink = take_fake_fanout_sink();
            let (_, _, bytes) = fixture_bytes(rate, 1, 128);
            pulseaudio::RecordSink::write(&mut sink, &bytes);
            drop(sink);
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            studio.toggle_recording();
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some() {
                studio.poll_recording_input();
                assert!(Instant::now() < deadline, "queued view finalization timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                studio.poll_publication_live_rebuild();
                assert!(Instant::now() < deadline, "view worker never blocked");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.pending_queued_resume.is_some());
            let before_clips: usize =
                studio.project.tracks.iter().map(|track| track.clips.len()).sum();
            let generation = studio.recording_context_generation;
            studio.change_view(View::Session);
            assert!(studio.view == View::Session);
            assert!(studio.pending_queued_resume.is_none());
            assert!(studio.error.as_deref().is_some_and(|error| error.contains("view changed")), "{:?}", studio.error);
            assert!(studio.recording_context_generation > generation);
            drop(gate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some() {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(300), "view poll blocked: {:?}", started.elapsed());
                assert!(Instant::now() < deadline, "view publication timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.recorder.is_none(), "obsolete Arrangement take started after view change");
            assert!(studio.view == View::Session, "queued take forced Arrangement view");
            assert_eq!(
                studio.project.tracks.iter().map(|track| track.clips.len()).sum::<usize>(),
                before_clips
            );
            drop(studio);
            drop(fanout);
        }
        // Competing Session-slot recording attempt while preparation is outstanding.
        {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, "queued-context-session");
            let source = add_streamed_test_clip(
                &mut studio,
                &dir.dir,
                rate,
                "context-session-stream.wav",
                80_000,
                0,
                8 * PPQ,
                None,
            );
            studio.project.session = Some(daw_core::Session::default());
            studio.settings.media_budget_mb = 512;
            install_private_alsa_driver(&mut studio);
            studio.start_playback();
            assert!(studio.playing, "{:?}", studio.error);
            let fanout = FakeFanoutGuard::enable();
            let gate = PrepGateGuard::media(&source, 1);
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "{:?}", studio.error);
            let mut sink = take_fake_fanout_sink();
            let (_, _, bytes) = fixture_bytes(rate, 1, 128);
            pulseaudio::RecordSink::write(&mut sink, &bytes);
            drop(sink);
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            studio.toggle_recording();
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some() {
                studio.poll_recording_input();
                assert!(Instant::now() < deadline, "queued session finalization timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                studio.poll_publication_live_rebuild();
                assert!(Instant::now() < deadline, "session worker never blocked");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.pending_queued_resume.is_some());
            // Enter Session playback context so the slot take uses the live
            // driver path without compiling synchronously against the gate.
            let mut midi = Track::new(4, "Keys", TrackKind::Midi);
            midi.armed = true;
            studio.project.tracks.push(midi);
            studio.computer_keyboard = true;
            studio.view = View::Session;
            studio.playback_view = View::Session;
            studio.playing = true;
            studio.toggle_session_take(4, 1);
            assert!(studio.pending_queued_resume.is_none(), "Session take left obsolete intent retained");
            assert!(studio.session_record_target.is_some(), "{:?}", studio.error);
            assert!(studio.midi_take.is_some(), "{:?}", studio.error);
            let generation = studio.recording_context_generation;
            drop(gate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some() {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(300), "session poll blocked: {:?}", started.elapsed());
                assert!(Instant::now() < deadline, "session publication timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.recording_context_generation >= generation);
            assert!(studio.session_record_target.is_some());
            assert!(studio.midi_take.is_some());
            assert!(studio.pending_queued_resume.is_none());
            studio.cancel_session_take();
            drop(studio);
            drop(fanout);
        }
    }

    #[test]
    fn rejected_arrangement_publication_swap_defers_full_restart_media_preparation() {
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) = two_armed_audio_studio(rate, "rejected-swap");
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "rejected-swap-stream.wav",
            80_000,
            0,
            8 * PPQ,
            None,
        );
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        assert!(studio.driver.is_some());
        clear_streamed_test_placements(&source);
        let fanout = FakeFanoutGuard::enable();
        let reject = RejectLiveSwapGuard::enable();
        // Let the first publication refresh prepare; block the fallback full
        // restart's second streamed preparation.
        let gate = PrepGateGuard::media(&source, 2);
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, 128);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        let before_compiles = studio.graph_compiles;
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(300),
                "rejected-swap publication blocked the UI: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "publication finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.publication_rebuild_job.is_some());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.graph_compiles == before_compiles {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(
                started.elapsed() < Duration::from_millis(500),
                "rejected live swap blocked the UI: {:?}",
                started.elapsed()
            );
            assert!(
                Instant::now() < deadline,
                "rejected live replacement never compiled: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        wait_for_publication_job(&mut studio, PublicationRebuildPurpose::FullRestart);
        assert!(
            studio.prepared_live_media_override.is_none(),
            "the rejected compile consumed prepared media"
        );
        let compiles_after_reject = studio.graph_compiles;
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(
                started.elapsed() < Duration::from_millis(500),
                "fallback media prep blocked the UI: {:?}",
                started.elapsed()
            );
            assert!(
                Instant::now() < deadline,
                "full restart worker never reached media preparation: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let started = Instant::now();
        studio.poll_publication_live_rebuild();
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "blocked full-restart media preparation blocked the UI: {:?}",
            started.elapsed()
        );
        assert!(studio.publication_rebuild_job.is_some());
        assert_eq!(studio.graph_compiles, compiles_after_reject);
        drop(gate);
        drop(reject);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some() {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(
                started.elapsed() < Duration::from_millis(500),
                "deferred full restart blocked the UI: {:?}",
                started.elapsed()
            );
            assert!(
                Instant::now() < deadline,
                "deferred full restart timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.playing);
        assert!(studio.driver.is_some());
        assert!(studio.graph_compiles > compiles_after_reject);
        assert!(studio.prepared_live_media_override.is_none());
        assert!(studio.media_transport.is_some());
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 1);
        }
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn rejected_swap_deferred_restart_primes_streamed_warp_at_one_saved_map_origin() {
        use daw_core::time::{Tempo, TempoMap};
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let saved_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let followed = daw_engine::midi_clock::followed_map(
            &saved_map,
            MusicalTime::from_ticks(960),
            Tempo::from_bpm(60.0).unwrap(),
        )
        .unwrap();
        let saved_origin = 48_000_u64;
        let followed_cursor = followed
            .sample_frame_at(MusicalTime::from_ticks(1_920), rate)
            .unwrap();
        assert_eq!(
            saved_map
                .sample_frame_at(MusicalTime::from_ticks(1_920), rate)
                .unwrap(),
            saved_origin
        );
        assert_ne!(followed_cursor, saved_origin);
        for followed_case in [false, true] {
            let tag = if followed_case {
                "warp-deferred-followed"
            } else {
                "warp-deferred-saved"
            };
            let (mut studio, dir, _devices) = two_armed_audio_studio(rate, tag);
            studio.project.tempo_map = saved_map.clone();
            studio.history = ProjectHistory::new(&studio.project);
            let source = add_streamed_test_clip(
                &mut studio,
                &dir.dir,
                rate,
                &format!("{tag}.wav"),
                260_000,
                0,
                8 * PPQ,
                Some(test_warp_ratio_settings()),
            );
            studio.settings.media_budget_mb = 512;
            install_private_alsa_driver(&mut studio);
            studio.playhead_frame = saved_origin;
            studio.start_playback();
            assert!(studio.playing, "{tag}: {:?}", studio.error);
            let initial_telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
            let deadline = Instant::now() + Duration::from_secs(5);
            while initial_telemetry
                .arrangement_seek_revision
                .load(Ordering::Acquire)
                != studio.arrangement_seek_revision
                || initial_telemetry.callbacks.load(Ordering::Acquire) == 0
            {
                assert!(Instant::now() < deadline, "{tag}: initial playback did not start");
                std::thread::sleep(Duration::from_millis(1));
            }
            if followed_case {
                studio.adopt_followed_map(followed.clone());
                studio.playhead_frame = followed_cursor;
                // Put the engine's project clock in the followed map's frame
                // coordinates too, matching a real adopted clock.
                let revision = studio.arrangement_seek_revision.wrapping_add(1);
                studio
                    .driver
                    .as_mut()
                    .unwrap()
                    .controller()
                    .seek_arrangement(followed_cursor, revision)
                    .unwrap();
                studio.arrangement_seek_revision = revision;
                studio.pending_arrangement_seek = Some(followed_cursor);
            }
            let fanout = FakeFanoutGuard::enable();
            let reject = RejectLiveSwapGuard::enable();
            let _warp_ready = WarpReadyWaitGuard::enable(&source);
            let gate = PrepGateGuard::media(&source, 1);
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "{tag}: {:?}", studio.error);
            let mut sink = take_fake_fanout_sink();
            let (_, _, bytes) = fixture_bytes(rate, 1, 512);
            pulseaudio::RecordSink::write(&mut sink, &bytes);
            drop(sink);
            let before_compiles = studio.graph_compiles;
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some() {
                let started = Instant::now();
                studio.poll_recording_input();
                assert!(
                    started.elapsed() < Duration::from_millis(300),
                    "{tag}: recording publication blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(Instant::now() < deadline, "{tag}: finalization timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{tag}: {:?}", studio.error);
            assert!(studio.publication_rebuild_job.is_some());
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(500),
                    "{tag}: live refresh prep blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    Instant::now() < deadline,
                    "{tag}: live refresh worker never blocked: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            // Let uninterrupted playback advance during the long live-refresh
            // preparation. The fallback handover must freeze at this newer
            // position instead of rewinding to the original worker snapshot.
            let ctx = eg_test_context();
            let mut frame = eframe::Frame::_new_kittest();
            let cursor_before = studio.playhead_frame;
            let deadline = Instant::now() + Duration::from_secs(2);
            while studio.playhead_frame <= cursor_before {
                assert!(
                    Instant::now() < deadline,
                    "{tag}: playback did not advance during live-refresh preparation"
                );
                std::thread::sleep(Duration::from_millis(5));
                full_ui_step(&ctx, &mut studio, &mut frame);
                assert!(
                    studio.publication_rebuild_job.is_some(),
                    "{tag}: blocked live-refresh job disappeared"
                );
            }
            drop(gate);
            // Hold the fallback worker before the rejection is applied.
            let gate = PrepGateGuard::media(&source, 1);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.graph_compiles == before_compiles {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(500),
                    "{tag}: rejected live swap blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    Instant::now() < deadline,
                    "{tag}: rejected swap never scheduled fallback: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{tag}: {:?}", studio.error);
            wait_for_publication_job(&mut studio, PublicationRebuildPurpose::FullRestart);
            let job = studio
                .publication_rebuild_job
                .as_ref()
                .expect("fallback full restart job missing");
            let handover_origin = job
                .expected_restart_origin
                .clone()
                .expect("fallback full restart must freeze a saved-map origin");
            let handover_frame = handover_origin.resolve(&studio.project.tempo_map, studio.sample_rate);
            assert!(
                handover_frame > saved_origin,
                "{tag}: handover origin did not advance past the initial snapshot"
            );
            assert!(matches!(job.purpose, PublicationRebuildPurpose::FullRestart));
            assert_eq!(job.expected_playhead, handover_frame);
            assert!(
                studio.driver.is_none(),
                "{tag}: full-restart handover left an active playback driver"
            );
            assert!(
                studio.parked_driver.is_some(),
                "{tag}: parked stream was not retained for the handover"
            );
            assert_eq!(
                studio.playhead_frame, handover_frame,
                "{tag}: handover did not freeze at the prepared origin"
            );
            assert_eq!(
                job.expected_transport_revision,
                Some(studio.transport_context_revision)
            );
            assert_eq!(
                job.expected_external_clock_revision,
                Some(studio.external_clock.revision)
            );
            assert!(studio.prepared_live_media_override.is_none());
            let compiles_after_reject = studio.graph_compiles;
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(500),
                    "{tag}: fallback media prep blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    Instant::now() < deadline,
                    "{tag}: fallback worker never blocked: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(studio.graph_compiles, compiles_after_reject);
            let playhead_before = studio.playhead_frame;
            let clock_revision = studio.external_clock.revision;
            let transport_revision = studio.transport_context_revision;
            for _ in 0..10 {
                std::thread::sleep(Duration::from_millis(5));
                full_ui_step(&ctx, &mut studio, &mut frame);
                assert!(
                    studio.publication_rebuild_job.is_some(),
                    "{tag}: blocked full-restart job disappeared"
                );
            }
            assert_eq!(
                studio.playhead_frame, playhead_before,
                "{tag}: frozen handover position advanced during fallback preparation"
            );
            assert_eq!(
                studio.playhead_frame, handover_frame,
                "{tag}: fallback preparation rewound the handover origin"
            );
            assert_eq!(studio.external_clock.revision, clock_revision);
            assert_eq!(studio.transport_context_revision, transport_revision);
            assert_eq!(
                studio
                    .publication_rebuild_job
                    .as_ref()
                    .unwrap()
                    .expected_restart_origin
                    .as_ref()
                    .map(|origin| origin.resolve(&studio.project.tempo_map, studio.sample_rate)),
                Some(handover_frame)
            );
            let capture = daw_engine::media::test_gates::arm_next_restart_output_capture(16_384);
            daw_engine::media::test_gates::clear_warp_underruns();
            drop(reject);
            drop(gate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some()
                || studio.publication_rebuild_needed
                || studio.deferred_publication_refresh.is_some()
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(500),
                    "{tag}: deferred full restart blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    Instant::now() < deadline,
                    "{tag}: deferred full restart timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{tag}: {:?}", studio.error);
            assert!(studio.playing);
            let driver = studio.driver.as_ref().expect("restarted driver acquired");
            assert_eq!(
                studio.playhead_frame, handover_frame,
                "{tag}: deferred restart rewound past the audible handover origin"
            );
            assert_eq!(studio.pending_arrangement_seek, Some(handover_frame));
            assert!(
                studio.external_clock.applied.is_none(),
                "{tag}: followed map leaked into the saved-map restart"
            );
            assert!(studio.prepared_live_media_override.is_none());
            let telemetry = Arc::clone(driver.telemetry());
            let deadline = Instant::now() + Duration::from_secs(5);
            while telemetry
                .arrangement_seek_revision
                .load(Ordering::Acquire)
                != studio.arrangement_seek_revision
                || telemetry.callbacks.load(Ordering::Acquire) == 0
            {
                assert!(Instant::now() < deadline, "{tag}: restarted driver never processed seek");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(
                capture.wait_samples(4096, Duration::from_secs(2)),
                "{tag}: restarted driver produced no captured blocks"
            );
            let samples = capture.samples();
            assert!(
                samples.iter().any(|sample| sample.abs() > 0.0),
                "{tag}: restarted driver output was silent"
            );
            let channels = usize::from(driver.info().channels).max(1);
            let block_frames = telemetry.health.last_buffer_frames.load(Ordering::Relaxed) as usize;
            assert!(block_frames > 0, "{tag}: callback block size was not observed");
            let block_len = block_frames.saturating_mul(channels).max(1);
            let first_nonzero_block = samples
                .chunks(block_len)
                .position(|block| block.iter().any(|sample| sample.abs() > 0.0));
            assert!(
                first_nonzero_block.is_some_and(|block| block <= 8),
                "{tag}: warped clip did not start in the first output blocks: {first_nonzero_block:?}"
            );
            assert_eq!(
                daw_engine::media::test_gates::warp_underrun_total(),
                0,
                "{tag}: primed streamed warp voice underran after deferred restart"
            );
            drop(capture);
            drop(studio);
            drop(fanout);
        }
    }

    #[test]
    fn retried_followed_map_full_restart_keeps_original_saved_map_origin() {
        use daw_core::time::{Tempo, TempoMap};
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let saved_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let followed = daw_engine::midi_clock::followed_map(
            &saved_map,
            MusicalTime::from_ticks(960),
            Tempo::from_bpm(60.0).unwrap(),
        )
        .unwrap();
        let saved_origin = 48_000_u64;
        let followed_cursor = followed
            .sample_frame_at(MusicalTime::from_ticks(1_920), rate)
            .unwrap();
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "followed-origin-retry");
        studio.project.tempo_map = saved_map.clone();
        studio.history = ProjectHistory::new(&studio.project);
        let source = add_identifiable_streamed_clip(
            &mut studio,
            &dir.dir,
            rate,
            "followed-origin.wav",
            120_000,
        );
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.playhead_frame = saved_origin;
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let initial_telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
        let deadline = Instant::now() + Duration::from_secs(5);
        while initial_telemetry
            .arrangement_seek_revision
            .load(Ordering::Acquire)
            != studio.arrangement_seek_revision
            || initial_telemetry.callbacks.load(Ordering::Acquire) == 0
        {
            assert!(Instant::now() < deadline, "initial playback did not start");
            std::thread::sleep(Duration::from_millis(1));
        }
        studio.adopt_followed_map(followed.clone());
        studio.playhead_frame = followed_cursor;
        let revision = studio.arrangement_seek_revision.wrapping_add(1);
        studio
            .driver
            .as_mut()
            .unwrap()
            .controller()
            .seek_arrangement(followed_cursor, revision)
            .unwrap();
        studio.arrangement_seek_revision = revision;
        studio.pending_arrangement_seek = Some(followed_cursor);
        let deadline = Instant::now() + Duration::from_secs(5);
        while initial_telemetry
            .arrangement_seek_revision
            .load(Ordering::Acquire)
            != revision
            || initial_telemetry.project_frame.load(Ordering::Relaxed) <= followed_cursor
        {
            assert!(
                Instant::now() < deadline,
                "followed-map playback did not advance from the seek point"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        clear_streamed_test_playheads(&source);
        let gate = PrepGateGuard::media(&source, 1);
        assert!(studio.schedule_publication_full_restart(None, None, None));
        wait_for_publication_job(&mut studio, PublicationRebuildPurpose::FullRestart);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(300));
            assert!(Instant::now() < deadline, "fallback worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        let job = studio.publication_rebuild_job.as_ref().expect("full restart job");
        let origin = job
            .expected_restart_origin
            .clone()
            .expect("saved-map restart origin");
        let origin_frame = origin.resolve(&studio.project.tempo_map, studio.sample_rate);
        assert!(
            origin_frame > saved_origin,
            "followed handover origin {origin_frame} did not advance past {saved_origin}"
        );
        assert_eq!(job.expected_playhead, origin_frame);
        assert_eq!(studio.playhead_frame, origin_frame);
        assert!(
            studio.external_clock.applied.is_none(),
            "followed map leaked into the saved-map restart transaction"
        );
        assert!(studio.driver.is_none() && studio.parked_driver.is_some());
        assert_eq!(streamed_test_playheads(&source), vec![origin_frame]);

        // Invalidate once through a valid media-budget change.
        studio.settings.media_budget_mb = 513;
        drop(gate);
        let gate = PrepGateGuard::media(&source, 1);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !studio
            .publication_rebuild_job
            .as_ref()
            .is_some_and(|job| job.expected_budget_mb == 513)
            || !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire)
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(300));
            assert!(
                Instant::now() < deadline,
                "budget-invalidated restart never reprepaired: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let job = studio.publication_rebuild_job.as_ref().expect("retry job");
        assert_eq!(
            job.expected_restart_origin
                .as_ref()
                .map(|origin| origin.resolve(&studio.project.tempo_map, studio.sample_rate)),
            Some(origin_frame)
        );
        assert_eq!(job.expected_playhead, origin_frame);
        assert_eq!(studio.playhead_frame, origin_frame);
        assert_eq!(streamed_test_playheads(&source), vec![origin_frame, origin_frame]);

        // Invalidate twice through a project change before releasing it.
        studio.project.tracks[0].volume = 0.6;
        drop(gate);
        let gate = PrepGateGuard::media(&source, 1);
        let previous_playheads = streamed_test_playheads(&source).len();
        let deadline = Instant::now() + Duration::from_secs(10);
        while streamed_test_playheads(&source).len() == previous_playheads
            || !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire)
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(300));
            assert!(
                Instant::now() < deadline,
                "project-invalidated restart never reprepaired: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let job = studio.publication_rebuild_job.as_ref().expect("second retry job");
        assert_eq!(
            job.expected_restart_origin
                .as_ref()
                .map(|origin| origin.resolve(&studio.project.tempo_map, studio.sample_rate)),
            Some(origin_frame)
        );
        assert_eq!(job.expected_playhead, origin_frame);
        assert_eq!(studio.playhead_frame, origin_frame);
        assert_eq!(
            streamed_test_playheads(&source),
            vec![origin_frame, origin_frame, origin_frame]
        );

        let capture = daw_engine::media::test_gates::arm_next_restart_output_capture(16_384);
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some()
            || studio.deferred_publication_refresh.is_some()
            || studio.publication_rebuild_needed
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(
                Instant::now() < deadline,
                "retried full restart timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.playing);
        assert_eq!(studio.playhead_frame, origin_frame);
        assert_eq!(studio.pending_arrangement_seek, Some(origin_frame));
        let driver = studio.driver.as_ref().expect("restarted driver");
        let telemetry = Arc::clone(driver.telemetry());
        let deadline = Instant::now() + Duration::from_secs(5);
        while telemetry
            .arrangement_seek_revision
            .load(Ordering::Acquire)
            != studio.arrangement_seek_revision
            || telemetry.callbacks.load(Ordering::Acquire) == 0
        {
            assert!(Instant::now() < deadline, "restarted engine never processed seek");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(capture.wait_samples(4096, Duration::from_secs(2)));
        let samples = capture.samples();
        let channels = usize::from(driver.info().channels).max(1);
        let expected_value = (origin_frame as f32 + 1.0) / 1_000_000.0;
        let first_left = samples
            .chunks_exact(channels)
            .map(|frame| frame[0])
            .find(|sample| sample.abs() > 0.0)
            .expect("restarted playback produced no audio");
        assert!(
            (first_left - expected_value).abs() < 1e-7,
            "decoded onset {first_left} does not match source frame {origin_frame} ({expected_value})"
        );
        drop(capture);
        drop(studio);
    }

    #[test]
    fn handover_stop_ack_preserves_exact_source_frame_continuity() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "handover-continuity");
        let source = add_identifiable_streamed_clip(
            &mut studio,
            &dir.dir,
            rate,
            "handover-ramp.wav",
            100_000,
        );
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        let capture = daw_engine::media::test_gates::arm_next_restart_output_capture(100_000);
        studio.playhead_frame = 0;
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
        let deadline = Instant::now() + Duration::from_secs(5);
        while telemetry
            .arrangement_seek_revision
            .load(Ordering::Acquire)
            != studio.arrangement_seek_revision
            || telemetry.project_frame.load(Ordering::Relaxed) < 4_096
        {
            assert!(Instant::now() < deadline, "initial playback did not advance");
            std::thread::sleep(Duration::from_millis(1));
        }
        let gate = PrepGateGuard::media(&source, 1);
        assert!(studio.schedule_publication_full_restart(None, None, None));
        wait_for_publication_job(&mut studio, PublicationRebuildPurpose::FullRestart);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(300));
            assert!(Instant::now() < deadline, "handover worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        let job = studio.publication_rebuild_job.as_ref().expect("handover job");
        let origin = job.expected_restart_origin.clone().expect("handover origin");
        let origin_frame = origin.resolve(&studio.project.tempo_map, studio.sample_rate);
        assert!(origin_frame > 0);
        // Release the gated worker immediately so the parked stream stays
        // silent only briefly before the restarted playback resumes.
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some()
            || studio.deferred_publication_refresh.is_some()
            || studio.publication_rebuild_needed
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(
                Instant::now() < deadline,
                "handover restart timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.playing);
        let driver = studio.driver.as_ref().expect("restarted driver");
        assert_eq!(studio.pending_arrangement_seek, Some(origin_frame));
        let telemetry = Arc::clone(driver.telemetry());
        let deadline = Instant::now() + Duration::from_secs(5);
        while telemetry
            .arrangement_seek_revision
            .load(Ordering::Acquire)
            != studio.arrangement_seek_revision
            || telemetry.callbacks.load(Ordering::Acquire) == 0
        {
            assert!(Instant::now() < deadline, "restarted driver never processed seek");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            capture.wait_samples(28_000, Duration::from_secs(5)),
            "capture did not span both sides of the handover"
        );
        let samples = capture.samples();
        let channels = usize::from(driver.info().channels).max(1);
        let mut indices = Vec::new();
        let mut repeated = 0_usize;
        let mut missing = 0_usize;
        let mut previous: Option<u64> = None;
        for frame in samples.chunks_exact(channels) {
            let Some(index) = identifiable_frame(frame[0]) else {
                continue;
            };
            if let Some(prev) = previous {
                if index <= prev {
                    repeated += 1;
                } else if index > prev + 1 {
                    missing += (index - prev - 1) as usize;
                }
            }
            previous = Some(index);
            indices.push(index);
        }
        assert_eq!(indices.first().copied(), Some(0), "old side did not begin at frame 0");
        assert!(
            indices.iter().any(|index| *index < origin_frame),
            "capture missing old-side frames before {origin_frame}"
        );
        assert!(
            indices.iter().any(|index| *index >= origin_frame),
            "capture missing new-side frames from {origin_frame}"
        );
        assert_eq!(repeated, 0, "handover repeated source frames");
        assert_eq!(missing, 0, "handover skipped source frames");
        let max_index = indices.iter().copied().max().unwrap_or(0);
        assert_eq!(
            indices.len() as u64,
            max_index + 1,
            "identified source frames were not contiguous"
        );
        drop(capture);
        studio.stop_playback();
        drop(studio);
    }

    #[test]
    fn rejected_handover_stop_closes_output_and_reports_explicit_failure() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) =
            two_armed_audio_studio(rate, "handover-stop-rejected");
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        assert!(studio.driver.is_some());
        let reject = RejectHandoverStopGuard::enable();
        assert!(!studio.schedule_publication_full_restart(None, None, None));
        assert!(!studio.playing);
        assert!(studio.driver.is_none() && studio.parked_driver.is_none());
        assert!(studio.pending_driver_handover.is_none());
        assert!(studio.publication_rebuild_job.is_none());
        assert!(!studio.publication_rebuild_needed);
        assert!(studio.deferred_publication_refresh.is_none());
        assert!(studio.publication_refresh_pending.is_none());
        let error = studio.error.clone().expect("rejected stop must be reported");
        assert!(
            error.contains("could not stop playback for the audio handover"),
            "{error}"
        );
        assert!(error.contains("audio command queue is full"), "{error}");
        assert!(studio.status.contains("playback stopped"), "{}", studio.status);
        drop(reject);
        studio.error = None;
        studio.start_playback();
        assert!(studio.playing, "retry after rejected stop failed: {:?}", studio.error);
        assert!(studio.driver.is_some());
        studio.stop_playback();
        drop(studio);
    }

    #[test]
    fn deferred_restart_is_invalidated_by_stop_and_new_play() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "deferred-stop-play");
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "stop-play.wav",
            160_000,
            0,
            8 * PPQ,
            None,
        );
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.playhead_frame = 48_000;
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let initial_telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
        let deadline = Instant::now() + Duration::from_secs(5);
        while initial_telemetry
            .arrangement_seek_revision
            .load(Ordering::Acquire)
            != studio.arrangement_seek_revision
            || initial_telemetry.callbacks.load(Ordering::Acquire) == 0
        {
            assert!(Instant::now() < deadline, "initial playback did not start");
            std::thread::sleep(Duration::from_millis(1));
        }
        let fanout = FakeFanoutGuard::enable();
        let reject = RejectLiveSwapGuard::enable();
        let gate = PrepGateGuard::media(&source, 2);
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, 256);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        let before_compiles = studio.graph_compiles;
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(started.elapsed() < Duration::from_millis(300));
            assert!(Instant::now() < deadline, "finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.publication_rebuild_job.is_some());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.graph_compiles == before_compiles {
            studio.poll_publication_live_rebuild();
            assert!(Instant::now() < deadline, "rejected swap never scheduled fallback");
            std::thread::sleep(Duration::from_millis(1));
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            studio.poll_publication_live_rebuild();
            assert!(Instant::now() < deadline, "fallback worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        let job = studio
            .publication_rebuild_job
            .as_ref()
            .expect("fallback full restart job missing");
        assert!(matches!(job.purpose, PublicationRebuildPurpose::FullRestart));
        assert_eq!(job.expected_playback_instance, Some(studio.playback_instance));
        assert!(studio.playing);
        assert!(studio.driver.is_none());
        assert!(studio.parked_driver.is_some());
        let old_instance = studio.playback_instance;

        // A newer Stop/Play transport session supersedes the blocked restart.
        studio.stop_playback();
        assert!(!studio.playing);
        assert_eq!(studio.playhead_frame, 0);
        assert!(studio.publication_rebuild_job.is_some());
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        assert!(studio.driver.is_some());
        assert!(studio.playback_instance > old_instance);
        let compiles_after_play = studio.graph_compiles;
        drop(reject);
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some()
            || studio.publication_rebuild_needed
            || studio.deferred_publication_refresh.is_some()
            || studio.publication_refresh_pending.is_some()
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(Instant::now() < deadline, "obsolete restart retirement timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.playing);
        assert!(studio.driver.is_some());
        assert_eq!(
            studio.graph_compiles, compiles_after_play,
            "obsolete full restart compiled or restarted newer playback"
        );
        assert_eq!(
            studio.playhead_frame, 0,
            "obsolete restart rewound newer playback"
        );
        assert!(studio.publication_rebuild_job.is_none());
        assert!(studio.publication_refresh_pending.is_none());
        assert!(studio.deferred_publication_refresh.is_none());
        assert!(!studio.publication_rebuild_needed);
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn obsolete_restart_does_not_clear_newer_buffer_reacquisition_or_allow_driverless_recording() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "obsolete-buffer-reacquire");
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "obsolete-buffer.wav",
            160_000,
            0,
            8 * PPQ,
            None,
        );
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.playhead_frame = 48_000;
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let initial_telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
        let deadline = Instant::now() + Duration::from_secs(5);
        while initial_telemetry
            .arrangement_seek_revision
            .load(Ordering::Acquire)
            != studio.arrangement_seek_revision
            || initial_telemetry.callbacks.load(Ordering::Acquire) == 0
        {
            assert!(Instant::now() < deadline, "initial playback did not start");
            std::thread::sleep(Duration::from_millis(1));
        }
        let fanout = FakeFanoutGuard::enable();
        let reject = RejectLiveSwapGuard::enable();
        let gate = PrepGateGuard::media(&source, 2);
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, 256);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        let before_compiles = studio.graph_compiles;
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(started.elapsed() < Duration::from_millis(300));
            assert!(Instant::now() < deadline, "finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.graph_compiles == before_compiles {
            studio.poll_publication_live_rebuild();
            assert!(Instant::now() < deadline, "rejected swap never scheduled fallback");
            std::thread::sleep(Duration::from_millis(1));
        }
        wait_for_publication_job(&mut studio, PublicationRebuildPurpose::FullRestart);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            studio.poll_publication_live_rebuild();
            assert!(Instant::now() < deadline, "fallback worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        let old_instance = studio.playback_instance;

        // A newer Stop/Play session supersedes the blocked restart, then a
        // buffer change drops its drivers and needs a fresh reacquisition.
        studio.stop_playback();
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        assert!(studio.driver.is_some());
        assert!(studio.playback_instance > old_instance);
        let compiles_after_play = studio.graph_compiles;
        let next_buffer = if studio.buffer_frames == 256 { 512 } else { 256 };
        studio.set_buffer_frames(next_buffer);
        assert!(studio.playing);
        assert!(studio.driver.is_none() && studio.parked_driver.is_none());
        assert_eq!(
            studio.deferred_publication_refresh,
            Some(DeferredPublicationRefresh::FullRestart)
        );
        assert!(studio.publication_rebuild_job.is_some());

        let before_project = studio.project.clone();
        studio.error = None;
        studio.status = "ready".into();
        studio.toggle_recording();
        assert!(studio.recorder.is_none(), "multitrack record started without output");
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("waiting for audio output to reopen before recording")),
            "{:?}",
            studio.error
        );
        studio.project.tracks[1].armed = false;
        studio.error = None;
        studio.toggle_recording();
        assert!(studio.recorder.is_none(), "single-track record started without output");
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("waiting for audio output to reopen before recording")),
            "{:?}",
            studio.error
        );
        let mut midi = Track::new(50, "Keys", TrackKind::Midi);
        midi.armed = true;
        studio.project.tracks.push(midi);
        studio.project.tracks[0].armed = false;
        studio.error = None;
        studio.start_midi_take(50);
        assert!(studio.midi_take.is_none(), "MIDI record started without output");
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("waiting for audio output to reopen before recording")),
            "{:?}",
            studio.error
        );
        studio.project = before_project;
        studio.history = ProjectHistory::new(&studio.project);
        studio.error = None;
        studio.status = "ready".into();

        // Releasing the obsolete worker must not discard the newer deferred
        // FullRestart: the current playback instance must reacquire output.
        drop(reject);
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some()
            || studio.deferred_publication_refresh.is_some()
            || studio.publication_rebuild_needed
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(
                Instant::now() < deadline,
                "buffer reacquisition timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.playing);
        assert!(
            studio.driver.is_some(),
            "obsolete restart cleared newer buffer reacquisition"
        );
        assert!(
            studio.graph_compiles > compiles_after_play,
            "buffer change did not genuinely restart/reacquire playback"
        );
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        // After genuine reacquisition an explicit Record succeeds.
        studio.toggle_recording();
        assert!(
            studio.recorder.is_some(),
            "explicit recording failed after reacquisition: {:?} {}",
            studio.error,
            studio.status
        );
        studio.stop_playback();
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "reacquisition take cleanup timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn deferred_restart_failure_stops_parked_only_output_and_ignores_warm_stream() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "deferred-parked-failure");
        let resident = dir.dir.join("resident-short.wav");
        write_test_stereo_wav(&resident, rate, 4_000);
        studio.media_loader = MediaLoader::new(dir.dir.join("resident-short-cache"), true);
        studio.decode_cached(&resident).unwrap();
        assert!(matches!(
            studio.media[&resident].asset.as_ref(),
            AudioAsset::Resident(_)
        ));
        let mut media_track = Track::new(30, "Resident", TrackKind::Audio);
        media_track.clips.push(Clip {
            id: 90,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Audio(AudioClip::new(resident.clone())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks.push(media_track);
        studio.history = ProjectHistory::new(&studio.project);
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "deferred-parked-stream.wav",
            120_000,
            0,
            8 * PPQ,
            None,
        );
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let gate = PrepGateGuard::media(&source, 1);
        assert!(studio.schedule_publication_full_restart(None, None, None));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            studio.poll_publication_live_rebuild();
            assert!(Instant::now() < deadline, "restart worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.playing);
        assert!(studio.driver.is_none());
        assert!(studio.parked_driver.is_some());
        let chosen_id = studio
            .current_audio_driver()
            .and_then(|driver| driver.info().device_id.parse::<cpal::DeviceId>().ok())
            .unwrap_or_else(|| cpal::DeviceId::new(cpal::HostId::Alsa, "default"));
        let saved_parked = studio.parked_driver.take();
        assert!(saved_parked.is_some());
        studio.settings.config_dir = Some(dir.dir.join("config"));
        studio.set_alsa_output(Some(chosen_id));
        assert!(studio.playing);
        assert!(studio.driver.is_none());
        assert!(studio.parked_driver.is_none());
        assert!(!studio.output_warm_attempted);
        assert!(studio.publication_rebuild_job.is_some());
        // Production warm-output update must not install a silent parked
        // stream while deferred playback reacquisition is outstanding.
        studio.warm_output_once();
        assert!(studio.driver.is_none());
        assert!(studio.parked_driver.is_none());
        // Even if a parked stream exists, a terminal preparation failure
        // requires an active playback driver and stops logical playback.
        studio.parked_driver = saved_parked;
        assert!(studio.parked_driver.is_some());
        studio.settings.media_budget_mb = 0;
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some()
            || studio.publication_rebuild_needed
            || studio.deferred_publication_refresh.is_some()
            || studio.publication_refresh_pending.is_some()
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(
                Instant::now() < deadline,
                "deferred parked failure timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!studio.playing, "parked-only output kept logical playback alive");
        assert!(studio.driver.is_none() && studio.parked_driver.is_none());
        let error = studio.error.clone().expect("preparation failure must be reported");
        assert!(error.contains("could not prepare the playback graph"), "{error}");
        assert!(error.contains("raise the media budget"), "{error}");
        assert!(studio.status.contains("playback stopped"), "{}", studio.status);
        assert!(studio.publication_rebuild_job.is_none());
        assert!(!studio.publication_rebuild_needed);
        assert!(studio.deferred_publication_refresh.is_none());
        assert!(studio.publication_refresh_pending.is_none());
        assert_eq!(
            studio.project.tracks.iter().map(|track| track.clips.len()).sum::<usize>(),
            2
        );
        for _ in 0..20 {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(150));
            assert!(!studio.playing);
            assert!(studio.publication_rebuild_job.is_none());
            assert_eq!(studio.error.as_deref(), Some(error.as_str()));
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(studio);
    }

    #[test]
    fn recording_waits_for_deferred_playback_reacquisition() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "deferred-recording-wait");
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "deferred-recording-wait.wav",
            120_000,
            0,
            8 * PPQ,
            None,
        );
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let gate = PrepGateGuard::media(&source, 1);
        assert!(studio.schedule_publication_full_restart(None, None, None));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            studio.poll_publication_live_rebuild();
            assert!(Instant::now() < deadline, "restart worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.playing);
        assert!(studio.driver.is_none());
        assert!(studio.parked_driver.is_some());
        assert!(
            !TEST_TRANSPORT_ENABLED.with(|enabled| enabled.get()),
            "paired negative case requires the fake transport exception disabled"
        );
        let before_project = studio.project.clone();
        let before_compiles = studio.graph_compiles;
        studio.toggle_recording();
        assert!(
            studio.recorder.is_none(),
            "multitrack recording armed without an active output clock"
        );
        assert_eq!(studio.project, before_project);
        assert_eq!(studio.graph_compiles, before_compiles);
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("waiting for audio output to reopen before recording")),
            "{:?}",
            studio.error
        );
        assert_eq!(studio.status, "recording not started");
        studio.project.tracks[1].armed = false;
        studio.error = None;
        studio.toggle_recording();
        assert!(
            studio.recorder.is_none(),
            "single-track recording armed without an active output clock"
        );
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("waiting for audio output to reopen before recording")),
            "{:?}",
            studio.error
        );
        assert_eq!(studio.graph_compiles, before_compiles);
        let mut midi = Track::new(50, "Keys", TrackKind::Midi);
        midi.armed = true;
        studio.project.tracks.push(midi);
        studio.project.tracks[0].armed = false;
        studio.error = None;
        studio.start_midi_take(50);
        assert!(
            studio.midi_take.is_none(),
            "midi recording armed without an active output clock"
        );
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("waiting for audio output to reopen before recording")),
            "{:?}",
            studio.error
        );
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some()
            || studio.publication_rebuild_needed
            || studio.deferred_publication_refresh.is_some()
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(Instant::now() < deadline, "deferred reacquisition timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.playing);
        assert!(studio.driver.is_some());
        assert!(!studio.playback_output_missing_for_recording());
        // After genuine output reacquisition, an explicit Record succeeds with
        // the fake transport exception still disabled.
        studio.project = before_project;
        studio.history = ProjectHistory::new(&studio.project);
        studio.error = None;
        let fanout = FakeFanoutGuard::enable();
        assert!(!TEST_TRANSPORT_ENABLED.with(|enabled| enabled.get()));
        studio.toggle_recording();
        assert!(
            studio.recorder.is_some(),
            "explicit recording failed after output reacquisition: {:?} {}",
            studio.error,
            studio.status
        );
        studio.stop_playback();
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "reacquisition take cleanup timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn publication_startup_and_worker_failures_use_bounded_recovery() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        // Publication worker creation failure during a deferred full restart
        // stops unavailable playback and does not retry in the poll loop.
        {
            let (mut studio, _dir, _devices) =
                two_armed_audio_studio(rate, "publication-spawn-failure");
            install_private_alsa_driver(&mut studio);
            studio.start_playback();
            assert!(studio.playing, "{:?}", studio.error);
            let project_before = studio.project.clone();
            studio.drop_all_drivers();
            assert!(studio.playing);
            assert!(studio.driver.is_none());
            let _spawn_failure = PublicationSpawnFailureGuard::fail(1);
            assert!(!studio.schedule_publication_full_restart(None, None, None));
            assert!(!studio.playing);
            assert!(studio.driver.is_none() && studio.parked_driver.is_none());
            let error = studio.error.clone().expect("spawn failure must be reported");
            assert!(error.contains("could not prepare the playback graph"), "{error}");
            assert!(error.contains("could not start playback media preparation"), "{error}");
            assert!(error.contains("simulated publication worker spawn failure"), "{error}");
            assert!(studio.status.contains("playback stopped"), "{}", studio.status);
            assert!(studio.publication_rebuild_job.is_none());
            assert!(!studio.publication_rebuild_needed);
            assert!(studio.deferred_publication_refresh.is_none());
            assert!(studio.publication_refresh_pending.is_none());
            assert_eq!(studio.project, project_before);
            for _ in 0..20 {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(150));
                assert!(!studio.playing);
                assert!(studio.publication_rebuild_job.is_none());
                assert_eq!(studio.error.as_deref(), Some(error.as_str()));
                std::thread::sleep(Duration::from_millis(1));
            }
            drop(_spawn_failure);
            studio.start_playback();
            assert!(studio.playing, "operator retry failed: {:?}", studio.error);
            assert!(studio.driver.is_some());
            drop(studio);
        }
        // Read-ahead thread creation failure inside a live refresh preserves
        // pending publication state and retries only after a settings change.
        let readahead_rate = 88_200_u32;
        {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(readahead_rate, "publication-readahead-failure");
            let source = add_streamed_test_clip(
                &mut studio,
                &dir.dir,
                readahead_rate,
                "readahead-failure.wav",
                120_000,
                0,
                8 * PPQ,
                None,
            );
            studio.settings.media_budget_mb = 512;
            install_private_alsa_driver(&mut studio);
            studio.start_playback();
            assert!(studio.playing, "{:?}", studio.error);
            assert!(studio.media_transport.is_some());
            if let Some((_, transport)) = studio.media_transport.take() {
                assert!(retire_media_transport(transport, None).is_ok());
            }
            fail_next_media_transport_spawn(readahead_rate);
            studio.publication_refresh_pending = Some(PendingPublicationRefresh::default());
            studio.schedule_publication_live_rebuild(None);
            assert!(studio.publication_rebuild_job.is_some());
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some() {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(500));
                assert!(
                    Instant::now() < deadline,
                    "read-ahead failure publication timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.playing);
            assert!(studio.driver.is_some());
            let error = studio.error.clone().expect("read-ahead failure must be reported");
            assert!(error.contains("could not prepare the playback graph"), "{error}");
            assert!(
                error.contains("simulated media transport read-ahead thread spawn failure"),
                "{error}"
            );
            assert!(
                studio.publication_refresh_pending.is_some(),
                "failed live refresh discarded pending publication state"
            );
            assert!(studio.publication_failure.is_some());
            assert!(studio.publication_rebuild_job.is_none());
            assert!(!studio.publication_rebuild_needed);
            let before_compiles = studio.graph_compiles;
            for _ in 0..20 {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(150));
                assert!(studio.playing);
                assert!(studio.driver.is_some());
                assert!(studio.publication_rebuild_job.is_none());
                assert_eq!(studio.graph_compiles, before_compiles);
                assert_eq!(studio.error.as_deref(), Some(error.as_str()));
                assert!(studio.publication_refresh_pending.is_some());
                assert!(studio.publication_failure.is_some());
                std::thread::sleep(Duration::from_millis(1));
            }
            studio.settings.media_budget_mb = 1024;
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_refresh_pending.is_some()
                || studio.publication_rebuild_job.is_some()
                || studio.publication_failure.is_some()
                || studio.publication_rebuild_needed
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(500));
                assert!(
                    Instant::now() < deadline,
                    "read-ahead retry timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{:?}", studio.error);
            assert!(studio.playing);
            assert!(studio.driver.is_some());
            assert!(studio.graph_compiles > before_compiles);
            assert!(studio.publication_refresh_pending.is_none());
            assert!(studio.publication_failure.is_none());
            assert!(studio.media_transport.is_some());
            assert!(matches!(
                studio.media[&source].asset.as_ref(),
                AudioAsset::Streamed(_)
            ));
            drop(studio);
        }
        // A disconnected preparation worker is terminal when no active
        // playback driver exists.
        {
            let (mut studio, _dir, _devices) =
                two_armed_audio_studio(rate, "publication-disconnected");
            install_private_alsa_driver(&mut studio);
            studio.start_playback();
            assert!(studio.playing);
            studio.drop_all_drivers();
            let (sender, receiver) = std::sync::mpsc::channel();
            drop(sender);
            let mut job = dummy_publication_job(receiver);
            job.purpose = PublicationRebuildPurpose::FullRestart;
            job.expected_project = studio.project.clone();
            job.expected_media = studio.live_media_signature();
            job.expected_transport = studio.live_media_transport_identity();
            job.expected_sample_rate = studio.sample_rate;
            job.expected_budget_mb = studio.settings.media_budget_mb;
            job.expected_streaming = studio.media_loader.streaming_enabled();
            job.expected_playback_view = studio.playback_view;
            job.expected_view = studio.view;
            job.expected_playhead = studio.playhead_frame;
            job.expected_tempo_map = studio.project.tempo_map.clone();
            job.expected_playback_instance = Some(studio.playback_instance);
            job.expected_transport_revision = None;
            job.expected_external_clock_revision = None;
            studio.publication_rebuild_job = Some(job);
            studio.poll_publication_live_rebuild();
            assert!(!studio.playing);
            assert!(studio.publication_rebuild_job.is_none());
            assert!(studio.driver.is_none() && studio.parked_driver.is_none());
            assert!(
                studio
                    .error
                    .as_deref()
                    .is_some_and(|error| error.contains("preparation worker disconnected")),
                "{:?}",
                studio.error
            );
            assert!(studio.status.contains("playback stopped"));
            assert!(studio.deferred_publication_refresh.is_none());
            assert!(studio.publication_refresh_pending.is_none());
            drop(studio);
        }
    }

    #[test]
    fn failed_live_refresh_preserves_pending_publication_until_budget_change() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "failed-live-refresh");
        let resident = dir.dir.join("failed-live-refresh-resident.wav");
        write_test_stereo_wav(&resident, rate, 4_000);
        studio.media_loader = MediaLoader::new(dir.dir.join("failed-live-refresh-cache"), true);
        studio.decode_cached(&resident).unwrap();
        assert!(matches!(
            studio.media[&resident].asset.as_ref(),
            AudioAsset::Resident(_)
        ));
        let mut media_track = Track::new(30, "Resident", TrackKind::Audio);
        media_track.clips.push(Clip {
            id: 90,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Audio(AudioClip::new(resident.clone())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks.push(media_track);
        studio.history = ProjectHistory::new(&studio.project);
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let fanout = FakeFanoutGuard::enable();
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let path = studio.recorder.as_ref().unwrap().path.clone();
        let (gate, _state) = PublicationGateGuard::new(&path);
        let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, 128);
        let callback_ns = clock.elapsed_ns().saturating_add(1);
        CaptureSinkCore::write_at(&mut sink, &bytes, callback_ns);
        drop(sink);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        // Budget is lowered while the finalizer is held so the post-take
        // live refresh fails with a budget error.
        studio.settings.media_budget_mb = 0;
        gate.release();
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() || studio.publication_rebuild_job.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(
                Instant::now() < deadline,
                "failed live refresh publication timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.playing);
        assert!(
            studio.driver.is_some(),
            "failed live refresh lost the working playback driver"
        );
        let error = studio.error.clone().expect("budget failure must be reported");
        assert!(error.contains("could not prepare the playback graph"), "{error}");
        assert!(error.contains("raise the media budget"), "{error}");
        assert!(
            studio.publication_refresh_pending.is_some(),
            "failed live refresh discarded pending publication state"
        );
        assert!(studio.publication_failure.is_some());
        assert!(studio.publication_rebuild_job.is_none());
        assert!(!studio.publication_rebuild_needed);
        assert!(studio.prepared_live_media_override.is_none());
        assert_eq!(
            studio.project.tracks.iter().map(|track| track.clips.len()).sum::<usize>(),
            3
        );
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        assert_eq!(studio.project.tracks[1].clips.len(), 1);
        assert!(studio.media.contains_key(&path));
        let before_compiles = studio.graph_compiles;
        for _ in 0..25 {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(150));
            assert!(studio.playing);
            assert!(studio.driver.is_some());
            assert!(studio.publication_rebuild_job.is_none());
            assert_eq!(studio.graph_compiles, before_compiles);
            assert_eq!(studio.error.as_deref(), Some(error.as_str()));
            assert!(studio.publication_refresh_pending.is_some());
            assert!(studio.publication_failure.is_some());
            std::thread::sleep(Duration::from_millis(1));
        }
        // Raising the media budget is an explicit relevant settings change:
        // the preserved refresh retries and the committed take enters the
        // running graph without stopping playback.
        studio.settings.media_budget_mb = 512;
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_refresh_pending.is_some()
            || studio.publication_rebuild_job.is_some()
            || studio.publication_failure.is_some()
            || studio.publication_rebuild_needed
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(
                Instant::now() < deadline,
                "pending live refresh retry timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.playing);
        assert!(studio.driver.is_some());
        assert!(
            studio.graph_compiles > before_compiles,
            "retry did not refresh the running playback graph"
        );
        assert!(studio.publication_refresh_pending.is_none());
        assert!(studio.publication_failure.is_none());
        assert!(studio.prepared_live_media_override.is_none());
        assert_eq!(
            studio.project.tracks.iter().map(|track| track.clips.len()).sum::<usize>(),
            3
        );
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn history_restoration_invalidates_queued_recording_for_live_refresh_and_queued_media() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        // LiveRefresh-held queued intent: Undo and Redo restore original plan
        // values before completion; the queued take stays canceled.
        {
            let (mut studio, _dir, _devices, _source, held) =
                resident_publication_studio(rate, "history-live-refresh");
            studio.history = ProjectHistory::new(&studio.project);
            studio.cycle_count_in_bars();
            let selection = studio.editor_selection();
            studio.history.observe(&mut studio.project, selection, false);
            assert!(studio.history.undo_len() >= 1);
            let fanout = prepare_blocked_queued_publication(&mut studio, rate, false);
            assert!(studio.pending_queued_resume.is_some());
            assert!(studio.publication_rebuild_job.is_some());
            let original_position = studio.history.position();
            let original_project = studio.project.clone();
            let revision_before = studio.recording_plan_revision;
            let mut guard = 0;
            while studio.project.count_in_bars != 0 {
                studio.menu_action(Some("undo"));
                guard += 1;
                assert!(guard < 10, "Undo never reached the plan change");
            }
            assert_eq!(studio.project.count_in_bars, 0);
            assert!(
                studio.pending_queued_resume.is_none(),
                "Undo did not cancel queued take for the intermediate plan state"
            );
            assert!(studio.recording_plan_revision > revision_before);
            let error = studio.error.clone().expect("Undo cancellation must be reported");
            assert!(error.contains("queued recording canceled"), "{error}");
            assert!(error.contains("recording plan changed"), "{error}");
            let revision_after_undo = studio.recording_plan_revision;
            let mut guard = 0;
            while studio.history.position() < original_position {
                studio.menu_action(Some("redo"));
                guard += 1;
                assert!(guard < 10, "Redo never returned to the original state");
            }
            assert_eq!(studio.project.count_in_bars, 1);
            assert_eq!(studio.project, original_project);
            assert!(
                studio.pending_queued_resume.is_none(),
                "Redo resurrected the canceled queued take"
            );
            assert!(studio.recording_plan_revision > revision_after_undo);
            let clips_before_release: usize =
                studio.project.tracks.iter().map(|track| track.clips.len()).sum();
            drop(held);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some()
                || studio.publication_rebuild_needed
                || studio.deferred_publication_refresh.is_some()
                || studio.publication_refresh_pending.is_some()
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(500));
                assert!(
                    Instant::now() < deadline,
                    "history live-refresh cleanup timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.recorder.is_none(), "canceled queued take started automatically");
            assert_eq!(
                studio.project.tracks.iter().map(|track| track.clips.len()).sum::<usize>(),
                clips_before_release
            );
            drop(studio);
            drop(fanout);
        }
        // QueuedMedia-held queued intent: History-panel jump traverses
        // intermediate plan states and returns to the original values; the
        // queued take remains canceled.
        {
            let (mut studio, _dir, _devices, _source, held) =
                resident_publication_studio(rate, "history-queued-media");
            studio.history = ProjectHistory::new(&studio.project);
            studio.cycle_count_in_bars();
            let selection = studio.editor_selection();
            studio.history.observe(&mut studio.project, selection, false);
            studio.cycle_count_in_bars();
            let selection = studio.editor_selection();
            studio.history.observe(&mut studio.project, selection, false);
            assert_eq!(studio.project.count_in_bars, 2);
            let fanout = prepare_blocked_queued_publication(&mut studio, rate, true);
            assert!(studio.pending_queued_resume.is_some());
            assert!(studio.publication_rebuild_job.is_some());
            assert!(matches!(
                studio.publication_rebuild_job.as_ref().unwrap().purpose,
                PublicationRebuildPurpose::QueuedMedia
            ));
            let original_position = studio.history.position();
            let original_project = studio.project.clone();
            let revision_before = studio.recording_plan_revision;
            studio.history_jump_to(0);
            assert_eq!(studio.project.count_in_bars, 0);
            assert!(
                studio.pending_queued_resume.is_none(),
                "History-panel jump did not cancel queued take at intermediate state"
            );
            assert!(studio.recording_plan_revision > revision_before);
            let revision_after_jump = studio.recording_plan_revision;
            studio.history_jump_to(original_position);
            assert_eq!(studio.project.count_in_bars, 2);
            assert_eq!(studio.project, original_project);
            assert!(
                studio.pending_queued_resume.is_none(),
                "History-panel return resurrected canceled queued take"
            );
            assert!(studio.recording_plan_revision > revision_after_jump);
            let clips_before_release: usize =
                studio.project.tracks.iter().map(|track| track.clips.len()).sum();
            drop(held);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some()
                || studio.publication_rebuild_needed
                || studio.deferred_publication_refresh.is_some()
                || studio.publication_refresh_pending.is_some()
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(500));
                assert!(
                    Instant::now() < deadline,
                    "history queued-media cleanup timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.recorder.is_none(), "canceled queued take started automatically");
            assert_eq!(
                studio.project.tracks.iter().map(|track| track.clips.len()).sum::<usize>(),
                clips_before_release
            );
            drop(studio);
            drop(fanout);
        }
    }

    #[test]
    fn failed_loop_publication_preserves_pending_refresh_and_renders_selected_comp() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let pass_frames = 12_000_u64;
        let frames = pass_frames as usize;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "loop-publication-retry");
        studio.project.tracks[1].armed = false;
        studio.project.metronome_enabled = false;
        studio.project.arrangement_loop = Some(daw_core::ArrangementLoop {
            start: MusicalTime::ZERO,
            end: MusicalTime::from_ticks(frames_to_ticks(pass_frames, rate, 120.0)),
            enabled: true,
        });
        studio.media_loader = MediaLoader::new(dir.dir.join("loop-publication-cache"), true);
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.playhead_frame = 0;
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let path = next_take_path(1).unwrap();
        let passes = LoopPasses::new(pass_frames, path.clone());
        let clock = Arc::new(CaptureClock {
            sample_rate: rate,
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        arm_capture(&clock);
        let (mut producer, mut consumer) = rtrb::RingBuffer::<StereoFrame>::new(frames * 2 + 8);
        for amplitude in [0.25_f32, 0.6_f32] {
            for _ in 0..frames {
                producer
                    .push(StereoFrame {
                        left: amplitude,
                        right: amplitude,
                    })
                    .unwrap();
            }
        }
        drop(producer);
        let stop = Arc::new(AtomicBool::new(false));
        let writer_stop = Arc::clone(&stop);
        let preview = Arc::new(CapturePreview::new());
        let worker = spawn_wav_writer_from(
            partial_path(&path),
            move |_| consumer.pop().ok(),
            move || writer_stop.load(Ordering::Acquire),
            rate,
            2,
            Arc::clone(&preview),
            Some(Arc::clone(&clock)),
            Some(Arc::clone(&passes)),
        )
        .unwrap();
        for _ in 0..frames * 2 {
            assert!(clock.commit_frame());
        }
        let plan = RecordingPlan {
            play_from: 0,
            start: 0,
            end: None,
            count_in: None,
            loop_pass: Some((0, pass_frames)),
            session_ticket: 0,
        };
        studio.recorder = Some(ActiveRecording {
            input_stream: None,
            #[cfg(feature = "native-pipewire")]
            native: None,
            tap: None,
            timing: Some(plan),
            stop,
            worker: Some(worker),
            dropped: Arc::new(AtomicU64::new(0)),
            path: path.clone(),
            track_id: 1,
            start_frame: 0,
            arm_frame: 0,
            armed_ns: 0,
            clock: Arc::clone(&clock),
            output_delay_frames: 0,
            calibration: None,
            preview,
            alignment: RecordingAlignment::default(),
            progress_frames: 0,
            progress_at: Instant::now(),
            passes: Some(Arc::clone(&passes)),
        });
        // Lower the budget so the post-comp live refresh fails while retaining
        // the committed loop take lanes.
        studio.settings.media_budget_mb = 0;
        studio.finish_recording();
        assert_eq!(studio.project.tracks[0].take_lanes.len(), 2);
        assert!(!studio.project.tracks[0].clips.is_empty());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_failure.is_none() {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(
                Instant::now() < deadline,
                "loop publication failure never arrived: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.playing);
        assert!(studio.driver.is_some(), "failed loop refresh lost playback driver");
        let error = studio.error.clone().expect("budget failure must be reported");
        assert!(error.contains("raise the media budget"), "{error}");
        assert!(
            studio.publication_refresh_pending.is_some(),
            "loop publication discarded pending refresh state"
        );
        assert!(studio.publication_rebuild_job.is_none());
        assert!(!studio.publication_rebuild_needed);
        let before_compiles = studio.graph_compiles;
        let capture = daw_engine::media::test_gates::arm_next_restart_output_capture(16_384);
        studio.settings.media_budget_mb = 512;
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_refresh_pending.is_some()
            || studio.publication_rebuild_job.is_some()
            || studio.publication_failure.is_some()
            || studio.publication_rebuild_needed
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(
                Instant::now() < deadline,
                "loop publication retry timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.playing);
        let driver = studio.driver.as_ref().expect("playback driver retained");
        assert!(studio.graph_compiles > before_compiles);
        assert!(studio.publication_refresh_pending.is_none());
        let telemetry = Arc::clone(driver.telemetry());
        let deadline = Instant::now() + Duration::from_secs(5);
        while telemetry
            .arrangement_seek_revision
            .load(Ordering::Acquire)
            != studio.arrangement_seek_revision
        {
            assert!(Instant::now() < deadline, "live swap never acknowledged");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(capture.wait_samples(8_192, Duration::from_secs(2)));
        let channels = usize::from(driver.info().channels).max(1);
        let samples = capture.samples();
        let tail: Vec<f32> = samples
            .chunks_exact(channels)
            .map(|frame| frame[0])
            .rev()
            .take(512)
            .collect();
        assert!(
            tail.iter().all(|sample| (*sample - 0.6).abs() < 0.01),
            "recovered graph did not render the newly selected loop comp: {:?}",
            tail.first()
        );
        // Explicit comp selection also refreshes the running graph to pass 1.
        let lane = studio.project.tracks[0].take_lanes[0].clone();
        let (start, end) = (lane.take.start.ticks(), lane.take.start.ticks() + lane.take.duration.ticks());
        let capture = daw_engine::media::test_gates::arm_next_restart_output_capture(16_384);
        studio.comp_select(1, lane.id, start, end).unwrap();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(capture.wait_samples(8_192, Duration::from_secs(2)));
        let samples = capture.samples();
        let tail: Vec<f32> = samples
            .chunks_exact(channels)
            .map(|frame| frame[0])
            .rev()
            .take(512)
            .collect();
        assert!(
            tail.iter().all(|sample| (*sample - 0.25).abs() < 0.01),
            "comp selection did not refresh the graph to pass 1: {:?}",
            tail.first()
        );
        drop(capture);
        studio.stop_playback();
        drop(studio);
    }

    #[test]
    fn disconnected_live_refresh_cancels_queued_intent_and_allows_recovery() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices, _source, held) =
            resident_publication_studio(rate, "disconnect-live-refresh");
        let fanout = prepare_blocked_queued_publication(&mut studio, rate, false);
        assert!(studio.pending_queued_resume.is_some());
        assert!(studio.publication_rebuild_job.is_some());
        {
            let job = studio
                .publication_rebuild_job
                .as_mut()
                .expect("live refresh job");
            let (sender, receiver) = std::sync::mpsc::channel();
            drop(sender);
            job.receiver = receiver;
        }
        studio.error = None;
        studio.poll_publication_live_rebuild();
        assert!(
            studio.pending_queued_resume.is_none(),
            "disconnected live refresh stranded queued recording intent: error={:?} status={} job={} needed={} failure={}",
            studio.error,
            studio.status,
            studio.publication_rebuild_job.is_some(),
            studio.publication_rebuild_needed,
            studio.publication_failure.is_some(),
        );
        assert!(studio.recorder.is_none(), "unintended automatic take started");
        assert!(studio.midi_take.is_none());
        assert!(studio.publication_rebuild_job.is_none());
        let error = studio.error.clone().expect("disconnect must be reported");
        assert!(error.contains("preparation worker disconnected"), "{error}");
        assert!(error.contains("queued recording canceled"), "{error}");
        assert!(studio.status.contains("queued recording canceled"), "{}", studio.status);
        assert!(
            studio.publication_refresh_pending.is_some(),
            "failed live refresh lost pending publication for recovery"
        );
        assert!(studio.publication_failure.is_some());
        let clips_before: usize = studio.project.tracks.iter().map(|track| track.clips.len()).sum();
        // A relevant settings change retries the preserved publication, and a
        // later explicit Record still works.
        studio.settings.media_budget_mb = 512;
        drop(held);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_failure.is_some()
            || studio.publication_refresh_pending.is_some()
            || studio.publication_rebuild_job.is_some()
            || studio.publication_rebuild_needed
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(
                Instant::now() < deadline,
                "recovery after disconnect timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.playing);
        assert_eq!(
            studio.project.tracks.iter().map(|track| track.clips.len()).sum::<usize>(),
            clips_before,
            "canceled queued intent created an automatic take"
        );
        studio.toggle_recording();
        assert!(
            studio.recorder.is_some(),
            "explicit Record failed after disconnect recovery: {:?} {}",
            studio.error,
            studio.status
        );
        studio.stop_playback();
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "explicit take cleanup timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn disconnected_obsolete_restart_does_not_suppress_newer_playback_or_record() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "disconnect-obsolete-restart");
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "disconnect-obsolete.wav",
            160_000,
            0,
            8 * PPQ,
            None,
        );
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.playhead_frame = 48_000;
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let initial_telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
        let deadline = Instant::now() + Duration::from_secs(5);
        while initial_telemetry
            .arrangement_seek_revision
            .load(Ordering::Acquire)
            != studio.arrangement_seek_revision
            || initial_telemetry.callbacks.load(Ordering::Acquire) == 0
        {
            assert!(Instant::now() < deadline, "initial playback did not start");
            std::thread::sleep(Duration::from_millis(1));
        }
        let fanout = FakeFanoutGuard::enable();
        let reject = RejectLiveSwapGuard::enable();
        let gate = PrepGateGuard::media(&source, 2);
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, 256);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        let before_compiles = studio.graph_compiles;
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.graph_compiles == before_compiles {
            studio.poll_publication_live_rebuild();
            assert!(Instant::now() < deadline, "fallback never scheduled");
            std::thread::sleep(Duration::from_millis(1));
        }
        wait_for_publication_job(&mut studio, PublicationRebuildPurpose::FullRestart);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            studio.poll_publication_live_rebuild();
            assert!(Instant::now() < deadline, "fallback worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        let old_instance = studio.playback_instance;
        studio.stop_playback();
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        assert!(studio.driver.is_some());
        assert!(studio.playback_instance > old_instance);
        let compiles_after_play = studio.graph_compiles;
        {
            let job = studio
                .publication_rebuild_job
                .as_mut()
                .expect("obsolete full restart job");
            let (sender, receiver) = std::sync::mpsc::channel();
            drop(sender);
            job.receiver = receiver;
        }
        drop(reject);
        drop(gate);
        studio.error = None;
        studio.poll_publication_live_rebuild();
        assert!(
            studio.error.is_none(),
            "obsolete disconnected worker installed failure on newer playback: {:?}",
            studio.error
        );
        assert!(studio.playing);
        assert!(studio.driver.is_some());
        assert_eq!(studio.graph_compiles, compiles_after_play);
        assert!(studio.publication_rebuild_job.is_none());
        assert!(studio.publication_failure.is_none());
        assert!(!studio.publication_rebuild_needed);
        assert!(studio.deferred_publication_refresh.is_none());
        assert!(studio.pending_driver_handover.is_none());
        studio.toggle_recording();
        assert!(
            studio.recorder.is_some(),
            "explicit Record failed after obsolete disconnect: {:?} {}",
            studio.error,
            studio.status
        );
        studio.stop_playback();
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "take cleanup timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn publication_prepares_restored_and_missing_uncached_sources_off_thread() {
        let rate = 48_000_u32;
        // Unavailable source: publication completes without UI discovery.
        {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, "publication-missing");
            let missing = dir.dir.join("still-missing.wav");
            add_missing_audio_clip(&mut studio, &missing);
            studio.settings.media_budget_mb = 512;
            install_private_alsa_driver(&mut studio);
            studio.start_playback();
            assert!(studio.playing, "{:?}", studio.error);
            let fanout = FakeFanoutGuard::enable();
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "{:?}", studio.error);
            let mut sink = take_fake_fanout_sink();
            let (_, _, bytes) = fixture_bytes(rate, 1, 128);
            pulseaudio::RecordSink::write(&mut sink, &bytes);
            drop(sink);
            let before_compiles = studio.graph_compiles;
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some() {
                let started = Instant::now();
                studio.poll_recording_input();
                assert!(started.elapsed() < Duration::from_millis(300), "missing publication blocked UI: {:?}", started.elapsed());
                assert!(Instant::now() < deadline, "missing publication finalization timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some() || studio.publication_rebuild_needed {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(500), "missing publication poll blocked: {:?}", started.elapsed());
                assert!(Instant::now() < deadline, "missing publication timed out: {:?} {}", studio.error, studio.status);
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{:?}", studio.error);
            assert!(!studio.media.contains_key(&missing), "missing source appeared without a worker load");
            assert!(studio.graph_compiles > before_compiles);
            assert!(studio.playing);
            drop(studio);
            drop(fanout);
        }
        // Restored resident and streamed sources load and prepare on the worker.
        for streaming in [false, true] {
            let (mut studio, dir, _devices) = two_armed_audio_studio(
                rate,
                if streaming { "publication-restored-streamed" } else { "publication-restored-resident" },
            );
            let restored = dir.dir.join("restored-source.wav");
            add_missing_audio_clip(&mut studio, &restored);
            let cache = dir.dir.join(format!("restored-cache-{streaming}"));
            studio.media_loader = MediaLoader::new(cache, streaming).with_resident_threshold(0);
            studio.settings.media_budget_mb = 512;
            install_private_alsa_driver(&mut studio);
            studio.start_playback();
            assert!(studio.playing, "streaming={streaming}: {:?}", studio.error);
            // Restore the file only after playback has started.
            write_test_stereo_wav(&restored, rate, 120_000);
            clear_streamed_test_placements(&restored);
            let fanout = FakeFanoutGuard::enable();
            let gate = PrepGateGuard::media(&restored, 1);
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "{:?}", studio.error);
            let mut sink = take_fake_fanout_sink();
            let (_, _, bytes) = fixture_bytes(rate, 1, 128);
            pulseaudio::RecordSink::write(&mut sink, &bytes);
            drop(sink);
            let before_compiles = studio.graph_compiles;
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some() {
                let started = Instant::now();
                studio.poll_recording_input();
                assert!(started.elapsed() < Duration::from_millis(300), "restored publication blocked UI: {:?}", started.elapsed());
                assert!(Instant::now() < deadline, "restored publication finalization timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(500), "restored worker blocked UI: {:?}", started.elapsed());
                assert!(Instant::now() < deadline, "restored worker never reached media gate: {:?} {}", studio.error, studio.status);
                std::thread::sleep(Duration::from_millis(1));
            }
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(studio.publication_rebuild_job.is_some());
            assert!(!studio.media.contains_key(&restored));
            assert_eq!(studio.graph_compiles, before_compiles);
            drop(gate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some() || studio.publication_rebuild_needed {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(500), "restored apply blocked UI: {:?}", started.elapsed());
                assert!(Instant::now() < deadline, "restored publication timed out: {:?} {}", studio.error, studio.status);
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "streaming={streaming}: {:?}", studio.error);
            assert!(studio.playing);
            assert!(studio.graph_compiles > before_compiles);
            let media = studio.media.get(&restored).expect("worker loaded restored source");
            assert_eq!(
                matches!(media.asset.as_ref(), AudioAsset::Streamed(_)),
                streaming,
                "restored media residency"
            );
            if streaming {
                assert!(studio.media_transport.is_some());
                assert!(!streamed_test_placements(&restored).is_empty());
            }
            assert!(studio.prepared_live_media_override.is_none());
            drop(studio);
            drop(fanout);
        }
        // A source restored after worker preparation stays missing during the
        // prepared compile; the UI must not discover and decode it.
        {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, "publication-prepared-missing");
            let later = dir.dir.join("appears-after-snapshot.wav");
            add_missing_audio_clip(&mut studio, &later);
            studio.view = View::Arrangement;
            studio.playback_view = View::Arrangement;
            let tempo_map = studio.project.tempo_map.clone();
            let snapshot = studio
                .live_media_snapshot(false, &tempo_map, studio.playhead_frame)
                .unwrap();
            let work = Studio::prepare_live_media_work(snapshot).unwrap();
            write_test_stereo_wav(&later, rate, 48_000);
            let ownership = studio
                .media_ownership
                .try_acquire()
                .expect("test ownership permit");
            let prepared = studio.apply_prepared_live_media(work, ownership);
            studio.prepared_live_media_override = Some(prepared);
            let decoders_before = studio.media_loader.decoder_calls();
            let mut graph = studio.compiled_graph().unwrap();
            assert!(!studio.media.contains_key(&later));
            assert_eq!(studio.media_loader.decoder_calls(), decoders_before);
            let frame = graph.render_frame(0);
            assert_eq!(frame.left.to_bits(), 0);
            assert_eq!(frame.right.to_bits(), 0);
        }
    }

    #[test]
    fn streamed_warped_publication_uses_worker_prepared_voice() {
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) = two_armed_audio_studio(rate, "warped-publication");
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "warped-publication-stream.wav",
            260_000,
            0,
            8 * PPQ,
            Some(test_warp_ratio_settings()),
        );
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let baseline_calls = warped_prep_calls(&source);
        clear_streamed_test_placements(&source);
        let fanout = FakeFanoutGuard::enable();
        let gate = PrepGateGuard::warped(&source);
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, 128);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        let before_compiles = studio.graph_compiles;
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(300),
                "warped publication blocked the UI: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "warped publication finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.publication_rebuild_job.is_some());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_WARPED_PREP_WAITING.load(Ordering::Acquire) {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(
                started.elapsed() < Duration::from_millis(500),
                "warped media preparation blocked the UI: {:?}",
                started.elapsed()
            );
            assert!(
                Instant::now() < deadline,
                "warped media worker never reached gate: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            warped_prep_calls(&source),
            baseline_calls + 1,
            "warped voice must be prepared on the publication worker"
        );
        let started = Instant::now();
        studio.poll_publication_live_rebuild();
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "blocked warped preparation blocked the UI: {:?}",
            started.elapsed()
        );
        assert!(studio.publication_rebuild_job.is_some());
        assert_eq!(studio.graph_compiles, before_compiles);
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some() {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(
                started.elapsed() < Duration::from_millis(500),
                "applying prepared warped publication blocked the UI: {:?}",
                started.elapsed()
            );
            assert!(
                Instant::now() < deadline,
                "warped publication timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.playing);
        assert!(studio.driver.is_some());
        assert!(studio.graph_compiles > before_compiles);
        assert_eq!(
            warped_prep_calls(&source),
            baseline_calls + 1,
            "UI compilation rebuilt the streamed warped voice instead of consuming the prepared one"
        );
        assert!(studio.prepared_live_media_override.is_none());
        assert!(studio.media_transport.is_some());
        assert!(studio.live_swap_pending);
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 1);
        }
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn delayed_publication_recomputes_streamed_placement_after_clock_adoption() {
        use daw_core::time::{Tempo, TempoMap};
        let rate = 48_000_u32;
        let saved_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let followed = daw_engine::midi_clock::followed_map(
            &saved_map,
            MusicalTime::from_ticks(960),
            Tempo::from_bpm(60.0).unwrap(),
        )
        .unwrap();
        let (mut studio, dir, _devices) = two_armed_audio_studio(rate, "followed-publication");
        studio.project.tempo_map = saved_map.clone();
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "followed-publication-stream.wav",
            120_000,
            1_920,
            480,
            None,
        );
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        clear_streamed_test_placements(&source);
        let fanout = FakeFanoutGuard::enable();
        let gate = PrepGateGuard::media(&source, 1);
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, 128);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        let before_compiles = studio.graph_compiles;
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(300),
                "followed publication blocked the UI: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "followed publication finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.publication_rebuild_job.is_some());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(
                started.elapsed() < Duration::from_millis(500),
                "delayed publication blocked the UI: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "publication worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            streamed_test_placements(&source),
            vec![48_000],
            "first worker snapshot should use the saved 120 BPM map"
        );
        let old_revision = studio.external_clock.revision;
        studio.adopt_followed_map(followed.clone());
        assert_eq!(studio.external_clock.revision, old_revision.wrapping_add(1));
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some() {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(
                started.elapsed() < Duration::from_millis(500),
                "followed publication poll blocked the UI: {:?}",
                started.elapsed()
            );
            assert!(
                Instant::now() < deadline,
                "followed publication timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let followed_start = followed
            .sample_frame_at(MusicalTime::from_ticks(1_920), rate)
            .unwrap();
        assert_eq!(
            saved_map
                .sample_frame_at(MusicalTime::from_ticks(1_920), rate)
                .unwrap(),
            48_000
        );
        assert_ne!(followed_start, 48_000);
        assert_eq!(
            streamed_test_placements(&source),
            vec![48_000, followed_start],
            "clock adoption during delayed publication must recompute streamed placement against the followed map"
        );
        assert!(studio.graph_compiles > before_compiles);
        assert!(studio.playing);
        assert!(studio.driver.is_some());
        assert!(studio.live_swap_pending);
        assert!(studio.prepared_live_media_override.is_none());
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 1);
        }
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn pending_and_racing_external_clock_acknowledgements_reprepare_publication_asynchronously() {
        use daw_core::time::{Tempo, TempoMap};
        let rate = 48_000_u32;
        let saved_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let followed = daw_engine::midi_clock::followed_map(
            &saved_map,
            MusicalTime::from_ticks(960),
            Tempo::from_bpm(60.0).unwrap(),
        )
        .unwrap();
        let followed_start = followed
            .sample_frame_at(MusicalTime::from_ticks(1_920), rate)
            .unwrap();
        assert_eq!(
            saved_map
                .sample_frame_at(MusicalTime::from_ticks(1_920), rate)
                .unwrap(),
            48_000
        );
        assert_ne!(followed_start, 48_000);
        for (case, ticket) in [("pending-later", 41_u32), ("ack-before-apply", 42_u32)] {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, &format!("clock-publication-{case}"));
            studio.project.tempo_map = saved_map.clone();
            let source = add_streamed_test_clip(
                &mut studio,
                &dir.dir,
                rate,
                &format!("clock-publication-{case}.wav"),
                120_000,
                1_920,
                480,
                None,
            );
            studio.settings.media_budget_mb = 512;
            install_private_alsa_driver(&mut studio);
            studio.start_playback();
            assert!(studio.playing, "{case}: {:?}", studio.error);
            clear_streamed_test_placements(&source);
            let fanout = FakeFanoutGuard::enable();
            let gate = PrepGateGuard::media(&source, 1);
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "{case}: {:?}", studio.error);
            let mut sink = take_fake_fanout_sink();
            let (_, _, bytes) = fixture_bytes(rate, 1, 128);
            pulseaudio::RecordSink::write(&mut sink, &bytes);
            drop(sink);
            let before_compiles = studio.graph_compiles;
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some() {
                let started = Instant::now();
                studio.poll_recording_input();
                assert!(started.elapsed() < Duration::from_millis(300), "{case}: publication blocked UI: {:?}", started.elapsed());
                assert!(Instant::now() < deadline, "{case}: publication finalization timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(500), "{case}: worker blocked UI: {:?}", started.elapsed());
                assert!(Instant::now() < deadline, "{case}: worker never blocked: {:?} {}", studio.error, studio.status);
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(streamed_test_placements(&source), vec![48_000]);
            if case == "pending-later" {
                studio.external_clock.pending = Some(PendingExternalClock {
                    ticket,
                    map: followed.clone(),
                    schedule: None,
                    frame: u64::MAX,
                });
                drop(gate);
                let deadline = Instant::now() + Duration::from_secs(10);
                while studio.publication_rebuild_job.is_some() {
                    let started = Instant::now();
                    studio.poll_publication_live_rebuild();
                    assert!(started.elapsed() < Duration::from_millis(500), "pending-clock poll blocked UI: {:?}", started.elapsed());
                    assert!(Instant::now() < deadline, "{case}: pending result did not defer");
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert!(studio.external_clock.pending.is_some());
                assert!(studio.publication_rebuild_needed);
                assert_eq!(studio.graph_compiles, before_compiles, "pending clock must not apply stale prepared voices");
                assert_eq!(streamed_test_placements(&source), vec![48_000]);
                // Acknowledge on a later UI frame; publication must reprepare
                // asynchronously against the followed map.
                let telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
                telemetry.external_clock_applied.store(ticket, Ordering::Release);
            } else {
                TEST_PUBLICATION_CLOCK_RACE.with(|slot| {
                    *slot.borrow_mut() = Some((ticket, followed.clone()));
                });
                drop(gate);
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some()
                || studio.publication_rebuild_needed
                || studio.deferred_publication_refresh.is_some()
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(500), "{case}: clock publication poll blocked UI: {:?}", started.elapsed());
                assert!(Instant::now() < deadline, "{case}: clock publication timed out: {:?} {}", studio.error, studio.status);
                std::thread::sleep(Duration::from_millis(1));
            }
            TEST_PUBLICATION_CLOCK_RACE.with(|slot| *slot.borrow_mut() = None);
            assert!(studio.error.is_none(), "{case}: {:?}", studio.error);
            assert!(studio.external_clock.pending.is_none());
            assert_eq!(studio.external_clock.applied, Some(followed.clone()));
            assert_eq!(
                streamed_test_placements(&source),
                vec![48_000, followed_start],
                "{case}: publication must reprepare streamed placement on the followed map"
            );
            let clip = &studio.project.tracks[2].clips[0];
            let ClipKind::Audio(audio) = &clip.kind else { panic!("audio") };
            assert_eq!(
                studio.arrangement_audio_placement_in_tempo(clip, audio, &followed).unwrap().start_frame,
                followed_start
            );
            assert!(studio.graph_compiles > before_compiles);
            assert!(studio.playing);
            assert!(studio.driver.is_some());
            assert!(studio.live_swap_pending);
            assert!(studio.prepared_live_media_override.is_none());
            drop(studio);
            drop(fanout);
        }
    }

    #[test]
    fn loop_fault_reports_folded_positions_for_later_and_boundary_passes() {
        let metrics = |captured_frames| CaptureFaultMetrics {
            kind: CaptureFaultKind::Overflow,
            captured_frames,
        };
        let position = |captured| LoopCaptureFaultPosition::from_loop(metrics(captured), 256, captured, 48_000);
        assert_eq!(
            (position(128).pass_number, position(128).current_pass_frames, position(128).project_frame),
            (1, 128, 48_128)
        );
        assert_eq!(
            (position(256).pass_number, position(256).current_pass_frames, position(256).project_frame),
            (1, 256, 48_256),
            "exact first wrap boundary"
        );
        assert_eq!(
            (position(257).pass_number, position(257).current_pass_frames, position(257).project_frame),
            (2, 1, 48_001)
        );
        assert_eq!(
            (position(384).pass_number, position(384).current_pass_frames, position(384).project_frame),
            (2, 128, 48_128),
            "partially completed second pass folds into the loop"
        );
        assert_eq!(
            (position(512).pass_number, position(512).current_pass_frames, position(512).project_frame),
            (2, 256, 48_256),
            "exact second wrap boundary"
        );
        assert_eq!(
            (position(600).pass_number, position(600).current_pass_frames, position(600).project_frame),
            (3, 88, 48_088),
            "third pass folds into the loop"
        );
        let padded = LoopCaptureFaultPosition::from_loop(metrics(384), 256, 389, 48_000);
        assert_eq!(padded.leading_padding, 5);
        assert_eq!((padded.pass_number, padded.current_pass_frames, padded.project_frame), (2, 133, 48_133));
    }

    #[test]
    fn loop_overflow_reports_cumulative_and_folded_project_positions_across_passes() {
        let rate = 48_000_u32;
        let pass_frames = 256_u64;
        let frames = 384_usize;
        let start_frame = 48_000_u64;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "loop-fault-passes");
        studio.project.tracks[1].armed = false;
        studio.history = ProjectHistory::new(&studio.project);
        let path = next_take_path(1).unwrap();
        let passes = LoopPasses::new(pass_frames, path.clone());
        let clock = Arc::new(CaptureClock {
            sample_rate: rate,
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        arm_capture(&clock);
        let (mut producer, mut consumer) = rtrb::RingBuffer::<StereoFrame>::new(frames + 8);
        for index in 0..frames {
            producer
                .push(StereoFrame {
                    left: index as f32 / 384.0,
                    right: -(index as f32 / 512.0),
                })
                .unwrap();
        }
        drop(producer);
        let stop = Arc::new(AtomicBool::new(false));
        let writer_stop = Arc::clone(&stop);
        let preview = Arc::new(CapturePreview::new());
        let worker = spawn_wav_writer_from(
            partial_path(&path),
            move |_| consumer.pop().ok(),
            move || writer_stop.load(Ordering::Acquire),
            rate,
            2,
            Arc::clone(&preview),
            Some(Arc::clone(&clock)),
            Some(Arc::clone(&passes)),
        )
        .unwrap();
        for _ in 0..frames {
            assert!(clock.commit_frame());
        }
        clock.latch_group_fault(1, frames as u64);
        let plan = RecordingPlan {
            play_from: start_frame,
            start: start_frame,
            end: None,
            count_in: None,
            loop_pass: Some((start_frame, start_frame + pass_frames)),
            session_ticket: 0,
        };
        studio.recorder = Some(ActiveRecording {
            input_stream: None,
            #[cfg(feature = "native-pipewire")]
            native: None,
            tap: None,
            timing: Some(plan),
            stop,
            worker: Some(worker),
            dropped: Arc::new(AtomicU64::new(0)),
            path: path.clone(),
            track_id: 1,
            start_frame,
            arm_frame: 0,
            armed_ns: 0,
            clock: Arc::clone(&clock),
            output_delay_frames: 0,
            calibration: None,
            preview,
            alignment: RecordingAlignment::default(),
            progress_frames: 0,
            progress_at: Instant::now(),
            passes: Some(Arc::clone(&passes)),
        });
        studio.finish_recording();
        let error = studio.error.clone().expect("loop fault warning missing");
        assert!(error.contains("recording buffer overran on the loop take"), "{error}");
        assert!(
            error.contains("captured frames: 384; WAV extent: 384 frames; leading padding: 0; loop pass: 2; current-pass extent: 128 frames; loop length: 256 frames; folded project position: frame 48128"),
            "{error}"
        );
        let track = studio.project.tracks.iter().find(|track| track.id == 1).unwrap();
        assert_eq!(track.take_lanes.len(), 2);
        assert!(!track.take_lanes[0].partial);
        assert!(track.take_lanes[1].partial);
        for (lane, expected) in track.take_lanes.iter().zip([256_u64, 128]) {
            let ClipKind::Audio(audio) = &lane.take.kind else { panic!("audio") };
            assert_eq!(read_wav_frame_count(&audio.source), expected);
            assert_eq!(
                studio.arrangement_audio_placement(&lane.take, audio).unwrap().start_frame,
                start_frame,
                "every published pass starts at the loop start"
            );
        }
    }

    fn read_wav_frame_count(path: &Path) -> u64 {
        let wav = hound::WavReader::open(path).unwrap();
        wav.duration() as u64
    }

    struct FinalizerSpawnFailureGuard {
        previous: bool,
    }

    impl FinalizerSpawnFailureGuard {
        fn fail() -> Self {
            let previous = TEST_FAIL_FINALIZER_SPAWN.with(|failed| failed.replace(true));
            Self { previous }
        }
    }

    impl Drop for FinalizerSpawnFailureGuard {
        fn drop(&mut self) {
            TEST_FAIL_FINALIZER_SPAWN.with(|failed| failed.set(self.previous));
        }
    }

    struct TeardownSpawnFailureGuard {
        previous: u32,
    }
    impl TeardownSpawnFailureGuard {
        fn fail_persistently() -> Self {
            let previous = TEST_FAIL_TEARDOWN_SPAWNS.with(|remaining| remaining.replace(u32::MAX));
            Self { previous }
        }

        fn allow_retry(&self) {
            TEST_FAIL_TEARDOWN_SPAWNS.with(|remaining| remaining.set(0));
        }
    }

    impl Drop for TeardownSpawnFailureGuard {
        fn drop(&mut self) {
            TEST_FAIL_TEARDOWN_SPAWNS.with(|remaining| remaining.set(self.previous));
        }
    }

    struct PublicationSpawnFailureGuard {
        previous: u32,
    }

    impl PublicationSpawnFailureGuard {
        fn fail(count: u32) -> Self {
            let previous = fail_next_publication_spawns(count);
            Self { previous }
        }
    }

    impl Drop for PublicationSpawnFailureGuard {
        fn drop(&mut self) {
            fail_next_publication_spawns(self.previous);
        }
    }

    #[test]
    fn midi_recording_uses_resolved_armed_destination_for_all_selections() {
        let base_project = || {
            let mut project = Project::new("MIDI destination", Tempo::from_bpm(120.0).unwrap());
            project.metronome_enabled = false;
            let mut armed = Track::new(1, "Armed A", TrackKind::Midi);
            armed.armed = true;
            let unarmed = Track::new(2, "Unarmed B", TrackKind::Midi);
            let audio = Track::new(3, "Audio C", TrackKind::Audio);
            project.tracks = vec![armed, unarmed, audio];
            project
        };
        for selected in [Some(2_u64), Some(3), None] {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project = base_project();
            studio.view = View::Arrangement;
            studio.playback_view = View::Arrangement;
            studio.selected_track = selected;
            studio.next_id = 100;
            studio.computer_keyboard = true;
            let _transport = TestTransportGuard::enable();
            studio.playing = true;
            studio.history = ProjectHistory::new(&studio.project);
            studio.toggle_recording();
            assert!(studio.midi_take.is_some(), "{selected:?}: {:?}", studio.error);
            let take = studio.midi_take.as_mut().unwrap();
            assert_eq!(take.track_id, 1, "selection {selected:?} captured the wrong track");
            take.note_on(0, 60, 100, 0);
            take.note_off(0, 60, 2_400);
            take.note_on(0, 64, 90, 2_400);
            take.note_off(0, 64, 4_800);
            studio.playhead_frame = 24_000;
            studio.finish_midi_take();
            let track = |id| {
                studio
                    .project
                    .tracks
                    .iter()
                    .find(|track| track.id == id)
                    .unwrap()
            };
            let armed = track(1);
            assert_eq!(armed.clips.len(), 1, "selection {selected:?}");
            let ClipKind::Midi(midi) = &armed.clips[0].kind else {
                panic!("expected midi clip")
            };
            assert_eq!(midi.notes.iter().map(|note| note.pitch).collect::<Vec<_>>(), [60, 64]);
            assert_eq!(track(2).clips.len(), 0, "selection {selected:?} wrote unarmed B");
            assert_eq!(track(3).clips.len(), 0, "selection {selected:?} wrote audio C");
            assert_eq!(studio.selected_track, Some(1));
            assert_eq!(studio.selected_clip, Some(armed.clips[0].id));
        }
    }

    #[test]
    fn midi_overdub_uses_resolved_armed_destination_not_selection() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("MIDI overdub destination", Tempo::from_bpm(120.0).unwrap());
        studio.project.metronome_enabled = false;
        let clip = |id: u64, pitch: u8| {
            let mut midi = MidiClip::new(Vec::new());
            midi.notes.push(MidiNote {
                expression: None,
                step: Default::default(),
                pitch,
                velocity: 100,
                muted: false,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
            });
            Clip {
                id,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(2 * PPQ),
                kind: ClipKind::Midi(midi),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            }
        };
        let mut armed = Track::new(1, "Armed A", TrackKind::Midi);
        armed.armed = true;
        armed.clips.push(clip(10, 48));
        let mut unarmed = Track::new(2, "Unarmed B", TrackKind::Midi);
        unarmed.clips.push(clip(20, 50));
        studio.project.tracks = vec![armed, unarmed];
        studio.view = View::Arrangement;
        studio.playback_view = View::Arrangement;
        studio.selected_track = Some(2);
        studio.next_id = 100;
        studio.computer_keyboard = true;
        studio.midi_overdub = true;
        let _transport = TestTransportGuard::enable();
        studio.playing = true;
        studio.history = ProjectHistory::new(&studio.project);
        studio.toggle_recording();
        assert!(studio.midi_take.is_some(), "{:?}", studio.error);
        let take = studio.midi_take.as_mut().unwrap();
        assert_eq!(take.track_id, 1);
        assert_eq!(take.overdub_clip, Some(10), "overdub resolved the selected unarmed track");
        take.note_on(0, 60, 100, 0);
        take.note_off(0, 60, 2_400);
        studio.playhead_frame = 24_000;
        studio.finish_midi_take();
        let ClipKind::Midi(armed_midi) = &studio.project.tracks[0].clips[0].kind else {
            panic!("midi")
        };
        assert_eq!(armed_midi.notes.len(), 2);
        assert!(armed_midi.notes.iter().any(|note| note.pitch == 60));
        let ClipKind::Midi(unarmed_midi) = &studio.project.tracks[1].clips[0].kind else {
            panic!("midi")
        };
        assert_eq!(unarmed_midi.notes.len(), 1);
        assert_eq!(unarmed_midi.notes[0].pitch, 50);
        assert_eq!(studio.selected_track, Some(1));
        assert_eq!(studio.selected_clip, Some(10));
    }

    #[test]
    fn empty_track_detail_action_after_stopped_session_playback_keeps_explicit_target() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) =
            two_armed_audio_studio(rate, "detail-stale-session");
        studio.project.tracks[1].armed = false;
        studio.selected_track = Some(2);
        studio.history = ProjectHistory::new(&studio.project);
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = false;
        studio.view = View::Arrangement;
        studio.playback_view = View::Session;
        let (_, help, enabled) = studio.empty_audio_track_record_control(2);
        assert!(enabled, "stopped stale Session playback view must not block explicit target: {help}");
        assert!(help.contains("armed tracks"), "{help}");
        studio.record_empty_audio_track_action(2);
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        assert!(studio.project.tracks[0].armed);
        assert!(studio.project.tracks[1].armed, "explicit detail target was not armed");
        let lanes = studio.recording_lane_track_ids();
        assert!(lanes.contains(&1) && lanes.contains(&2), "{lanes:?}");
        drop(studio);
        drop(fanout);

        let (mut studio, _dir, _devices) =
            two_armed_audio_studio(rate, "detail-session-playing");
        studio.project.tracks[1].armed = false;
        studio.selected_track = Some(2);
        studio.view = View::Arrangement;
        studio.playback_view = View::Session;
        studio.playing = true;
        let (_, help, enabled) = studio.empty_audio_track_record_control(2);
        assert!(!enabled, "active Session playback must disable explicit Arrangement target");
        assert!(help.contains("stop Session playback"), "{help}");
        studio.record_empty_audio_track_action(2);
        assert!(studio.recorder.is_none());
        assert!(studio.error.as_deref().is_some_and(|error| error.contains("stop Session playback")));

        let (mut studio, _dir, _devices) =
            two_armed_audio_studio(rate, "detail-session-view");
        studio.project.tracks[1].armed = false;
        studio.selected_track = Some(2);
        studio.view = View::Session;
        studio.playback_view = View::Arrangement;
        studio.playing = false;
        let (_, help, enabled) = studio.empty_audio_track_record_control(2);
        assert!(!enabled, "Session view must disable explicit Arrangement target");
        assert!(help.contains("switch to Arrangement"), "{help}");
        studio.record_empty_audio_track_action(2);
        assert!(studio.recorder.is_none());
        assert!(studio.error.as_deref().is_some_and(|error| error.contains("switch to Arrangement")));
    }

    #[test]
    fn empty_track_detail_action_includes_armed_target_and_rolls_back_failed_preflight() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "detail-target-success");
        studio.project.tracks[1].armed = false;
        studio.selected_track = Some(2);
        studio.history = ProjectHistory::new(&studio.project);
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = false;
        let (_, help, enabled) = studio.empty_audio_track_record_control(2);
        assert!(enabled, "{help}");
        assert!(help.contains("armed tracks"), "{help}");
        studio.record_empty_audio_track_action(2);
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        assert!(studio.project.tracks[0].armed);
        assert!(studio.project.tracks[1].armed, "explicit detail target was not armed");
        let lanes = studio.recording_lane_track_ids();
        assert!(lanes.contains(&1) && lanes.contains(&2), "{lanes:?}");
        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(rate, 1, 128);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "detail action finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 1);
        }
        // The automatic arm and the recorded pass are both observable History
        // edits; undoing the pass removes both clips while keeping the arm.
        assert_eq!(studio.history.undo_len(), 2);
        studio.history_step(false);
        assert!(studio.project.tracks.iter().all(|track| track.clips.is_empty()));
        assert!(studio.project.tracks[1].armed);
        studio.history_step(true);
        for track in &studio.project.tracks {
            assert_eq!(track.clips.len(), 1);
        }
        drop(studio);
        drop(fanout);

        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "detail-target-failure");
        studio.project.tracks[1].armed = false;
        studio.selected_track = Some(2);
        studio.history = ProjectHistory::new(&studio.project);
        install_private_alsa_driver(&mut studio);
        TEST_MONITOR_GAINS.with(|gains| gains.borrow_mut().clear());
        let fanout = FakeFanoutGuard::enable()
            .enable_transport()
            .fail_next("simulated input open failure");
        studio.playing = false;
        let before = studio.project.clone();
        let dirty = studio.dirty;
        let status = studio.status.clone();
        let undo = studio.history.undo_len();
        studio.record_empty_audio_track_action(2);
        assert!(studio.recorder.is_none());
        let error = studio.error.clone().expect("preflight failure must be reported");
        assert!(error.contains("simulated input open failure"), "{error}");
        assert_eq!(studio.project, before);
        assert!(studio.project.tracks[0].armed);
        assert!(!studio.project.tracks[1].armed);
        assert_eq!(studio.dirty, dirty);
        assert_eq!(studio.status, status);
        assert_eq!(studio.history.undo_len(), undo);
        let gains = TEST_MONITOR_GAINS.with(|gains| gains.borrow().clone());
        assert!(
            gains.iter().all(|&(track, gain)| track != 2 || gain <= 0.0),
            "failed detail preflight ramped target monitor: {gains:?}"
        );
        drop(studio);
        drop(fanout);

        let mut studio = Studio::with_sample_rate(rate);
        studio.project = Project::new("Incompatible detail target", Tempo::from_bpm(120.0).unwrap());
        studio.project.metronome_enabled = false;
        studio.view = View::Arrangement;
        studio.playback_view = View::Arrangement;
        let first_source = fake_capture_source("pulse-one", "Interface One", 2);
        let second_source = fake_capture_source("pulse-two", "Interface Two", 2);
        let mut first = Track::new(1, "Armed One", TrackKind::Audio);
        first.armed = true;
        first.record_input_id = Some(first_source.saved_id().into_owned());
        first.record_input = Some(first_source.label.clone());
        first.record_input_channels = RecordInputChannels::Mono1;
        let mut second = Track::new(2, "Target Two", TrackKind::Audio);
        second.record_input_id = Some(second_source.saved_id().into_owned());
        second.record_input = Some(second_source.label.clone());
        second.record_input_channels = RecordInputChannels::Mono1;
        studio.project.tracks = vec![first, second];
        studio.selected_track = Some(2);
        studio.capture_devices = Some((Instant::now(), Ok(vec![first_source, second_source])));
        studio.history = ProjectHistory::new(&studio.project);
        let before = studio.project.clone();
        let (_, help, enabled) = studio.empty_audio_track_record_control(2);
        assert!(!enabled, "incompatible target action should be disabled");
        assert!(help.contains("different inputs"), "{help}");
        studio.record_empty_audio_track_action(2);
        assert!(studio.recorder.is_none());
        assert!(studio.error.as_deref().is_some_and(|error| error.contains("different inputs")));
        assert_eq!(studio.project, before);
        assert!(!studio.project.tracks[1].armed);
        assert_eq!(studio.history.undo_len(), 0);
    }

    #[test]
    fn effective_auto_rate_change_reprepares_monitor_and_full_restart_asynchronously() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let new_rate = 96_000_u32;
        // Monitor refresh: a newer AUTO server-rate probe arrives while the
        // 48 kHz worker is blocked. The obsolete result must retire off the UI
        // thread and reprepare at 96 kHz before opening the driver.
        {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, "auto-monitor-rate");
            let source = add_streamed_test_clip(
                &mut studio,
                &dir.dir,
                rate,
                "auto-monitor-rate.wav",
                120_000,
                0,
                8 * PPQ,
                None,
            );
            studio.settings.media_budget_mb = 512;
            studio.backend = Backend::PulseAudio;
            studio.settings.preferred_sample_rate = None;
            studio.audio_health.server_rate = Some(rate);
            clear_streamed_test_placements(&source);
            clear_streamed_test_playheads(&source);
            let gate = PrepGateGuard::media(&source, 1);
            assert!(studio.schedule_publication_monitor_refresh_preserving(None, None));
            let job = studio.publication_rebuild_job.as_ref().expect("monitor job");
            assert!(matches!(job.purpose, PublicationRebuildPurpose::MonitorRefresh));
            assert_eq!(job.expected_sample_rate, rate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(300),
                    "monitor media prep blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(Instant::now() < deadline, "monitor worker never blocked");
                std::thread::sleep(Duration::from_millis(1));
            }
            studio.apply_device_probe(DeviceProbe {
                server_rate: Some(new_rate),
                ..DeviceProbe::default()
            });
            assert_eq!(studio.audio_health.server_rate, Some(new_rate));
            assert_eq!(studio.sample_rate, rate, "probe switched media on the UI thread");
            drop(gate);
            let deadline = Instant::now() + Duration::from_secs(5);
            while TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                assert!(Instant::now() < deadline, "old monitor worker never released");
                std::thread::sleep(Duration::from_millis(1));
            }
            let second_gate = PrepGateGuard::media(&source, 1);
            let before_compiles = studio.graph_compiles;
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(300),
                    "old monitor result poll blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    Instant::now() < deadline,
                    "monitor refresh never re-prepared at the new rate: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(studio.sample_rate, new_rate);
            let job = studio.publication_rebuild_job.as_ref().expect("new monitor job");
            assert!(matches!(job.purpose, PublicationRebuildPurpose::MonitorRefresh));
            assert_eq!(job.expected_sample_rate, new_rate);
            assert_eq!(studio.graph_compiles, before_compiles);
            assert!(studio.driver.is_none());
            for _ in 0..3 {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(150),
                    "blocked new-rate monitor poll blocked UI: {:?}",
                    started.elapsed()
                );
                assert_eq!(studio.graph_compiles, before_compiles);
                std::thread::sleep(Duration::from_millis(1));
            }
            drop(second_gate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some()
                || studio.publication_rebuild_needed
                || studio.deferred_publication_refresh.is_some()
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(500),
                    "new-rate monitor apply blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    Instant::now() < deadline,
                    "new-rate monitor refresh timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{:?}", studio.error);
            assert_eq!(studio.sample_rate, new_rate);
            assert!(studio.graph_compiles > before_compiles);
            let driver = studio.driver.as_ref().expect("monitor driver acquired");
            assert_eq!(driver.info().sample_rate, new_rate);
            let media = studio.media.get(&source).expect("source prepared at new rate");
            assert_eq!(media.asset.id().sample_rate.get(), new_rate);
            assert!(matches!(media.asset.as_ref(), AudioAsset::Streamed(_)));
            assert!(studio.prepared_live_media_override.is_none());
            assert!(streamed_test_placements(&source).len() >= 2);
            drop(studio);
        }
        // Full restart: the same effective-rate change during a delayed
        // restart worker must not fall back to synchronous UI preparation.
        {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, "auto-full-rate");
            let source = add_streamed_test_clip(
                &mut studio,
                &dir.dir,
                rate,
                "auto-full-rate.wav",
                120_000,
                0,
                8 * PPQ,
                None,
            );
            studio.settings.media_budget_mb = 512;
            install_private_alsa_driver(&mut studio);
            studio.start_playback();
            assert!(studio.playing, "{:?}", studio.error);
            studio.backend = Backend::PulseAudio;
            studio.settings.preferred_sample_rate = None;
            studio.audio_health.server_rate = Some(rate);
            clear_streamed_test_placements(&source);
            clear_streamed_test_playheads(&source);
            let gate = PrepGateGuard::media(&source, 1);
            assert!(studio.schedule_publication_full_restart(None, None, None));
            wait_for_publication_job(&mut studio, PublicationRebuildPurpose::FullRestart);
            let job = studio.publication_rebuild_job.as_ref().expect("full restart job");
            assert_eq!(job.expected_sample_rate, rate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(300),
                    "full-restart media prep blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(Instant::now() < deadline, "full-restart worker never blocked");
                std::thread::sleep(Duration::from_millis(1));
            }
            studio.apply_device_probe(DeviceProbe {
                server_rate: Some(new_rate),
                ..DeviceProbe::default()
            });
            assert_eq!(studio.sample_rate, rate);
            drop(gate);
            let deadline = Instant::now() + Duration::from_secs(5);
            while TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                assert!(Instant::now() < deadline, "old full-restart worker never released");
                std::thread::sleep(Duration::from_millis(1));
            }
            let second_gate = PrepGateGuard::media(&source, 1);
            let before_compiles = studio.graph_compiles;
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(300),
                    "old full-restart result poll blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    Instant::now() < deadline,
                    "full restart never re-prepared at the new rate: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(studio.sample_rate, new_rate);
            let job = studio.publication_rebuild_job.as_ref().expect("new full restart job");
            assert!(matches!(job.purpose, PublicationRebuildPurpose::FullRestart));
            assert_eq!(job.expected_sample_rate, new_rate);
            assert_eq!(studio.graph_compiles, before_compiles);
            assert!(studio.playing);
            for _ in 0..3 {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(150),
                    "blocked new-rate restart poll blocked UI: {:?}",
                    started.elapsed()
                );
                assert_eq!(studio.graph_compiles, before_compiles);
                std::thread::sleep(Duration::from_millis(1));
            }
            drop(second_gate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some()
                || studio.publication_rebuild_needed
                || studio.deferred_publication_refresh.is_some()
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(500),
                    "new-rate restart apply blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    Instant::now() < deadline,
                    "new-rate full restart timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{:?}", studio.error);
            assert!(studio.playing);
            assert_eq!(studio.sample_rate, new_rate);
            assert!(studio.graph_compiles > before_compiles);
            let driver = studio.driver.as_ref().expect("restarted driver acquired");
            assert_eq!(driver.info().sample_rate, new_rate);
            let media = studio.media.get(&source).expect("source prepared at new rate");
            assert_eq!(media.asset.id().sample_rate.get(), new_rate);
            assert!(matches!(media.asset.as_ref(), AudioAsset::Streamed(_)));
            assert!(studio.prepared_live_media_override.is_none());
            assert_eq!(
                studio
                    .project
                    .tracks
                    .iter()
                    .map(|track| track.clips.len())
                    .sum::<usize>(),
                1
            );
            drop(studio);
        }
        // Active take: an obsolete 48 kHz worker result must not switch the
        // clock or media state while capture is running; finalization keeps
        // the capture clock's authoritative rate.
        {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, "auto-active-take-rate");
            let source = add_streamed_test_clip(
                &mut studio,
                &dir.dir,
                rate,
                "auto-active-take-rate.wav",
                120_000,
                0,
                8 * PPQ,
                None,
            );
            studio.settings.media_budget_mb = 512;
            studio.backend = Backend::PulseAudio;
            studio.settings.preferred_sample_rate = None;
            studio.audio_health.server_rate = Some(rate);
            let gate = PrepGateGuard::media(&source, 1);
            assert!(studio.schedule_publication_monitor_refresh_preserving(None, None));
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(300));
                assert!(Instant::now() < deadline, "active-take worker never blocked");
                std::thread::sleep(Duration::from_millis(1));
            }
            let fanout = FakeFanoutGuard::enable().enable_transport();
            studio.playing = false;
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "{:?}", studio.error);
            assert_eq!(studio.sample_rate, rate);
            studio.apply_device_probe(DeviceProbe {
                server_rate: Some(new_rate),
                ..DeviceProbe::default()
            });
            assert_eq!(studio.audio_health.server_rate, Some(new_rate));
            drop(gate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some() {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(300));
                assert!(Instant::now() < deadline, "obsolete worker never retired");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(
                studio.sample_rate, rate,
                "obsolete publication switched sample rate during active take"
            );
            assert!(studio.recorder.is_some(), "active take disappeared");
            let capture_rate = studio.recorder.as_ref().unwrap().clock.sample_rate;
            assert_eq!(capture_rate, rate);
            assert_eq!(
                studio.media[&source].asset.id().sample_rate.get(),
                rate,
                "obsolete publication replaced media during active take"
            );
            let mut sink = take_fake_fanout_sink();
            let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
            let (_, _, bytes) = fixture_bytes(rate, 1, 128);
            let callback_ns = clock.elapsed_ns().saturating_add(1);
            CaptureSinkCore::write_at(&mut sink, &bytes, callback_ns);
            drop(sink);
            let expected_placement =
                studio.tap_take_placement_at_rate(0, 128, capture_rate);
            studio.playing = false;
            studio.deferred_publication_refresh = None;
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some() || studio.publication_rebuild_job.is_some() {
                let started = Instant::now();
                studio.poll_recording_input();
                assert!(started.elapsed() < Duration::from_millis(300));
                assert!(Instant::now() < deadline, "active-take finalization timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{:?}", studio.error);
            assert_eq!(studio.project.tracks[0].clips.len(), 1);
            let clip = &studio.project.tracks[0].clips[0];
            assert_eq!(
                clip.start.ticks(),
                expected_placement.0,
                "take placement did not retain the capture rate"
            );
            assert_eq!(
                clip.duration.ticks(),
                expected_placement.1,
                "take duration did not retain the capture rate"
            );
            drop(studio);
            drop(fanout);
        }
    }

    #[test]
    fn capture_rate_remains_authoritative_through_finalization() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let switched_rate = 96_000_u32;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "capture-rate-finalization");
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = false;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
        let mut sink = take_fake_fanout_sink();
        let (left, right, bytes) = fixture_bytes(rate, 1, 128);
        let callback_ns = clock.elapsed_ns().saturating_add(1);
        CaptureSinkCore::write_at(&mut sink, &bytes, callback_ns);
        drop(sink);
        let expected_placement = studio.tap_take_placement_at_rate(0, 128, rate);
        assert_ne!(
            expected_placement.1,
            studio.tap_take_placement_at_rate(0, 128, switched_rate).1,
            "test rates must produce distinct placements"
        );
        // Simulate an obsolete clock mutation while the take is active; the
        // capture clock's rate still owns finalization and placement.
        studio.switch_sample_rate(switched_rate);
        studio.playing = false;
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(started.elapsed() < Duration::from_millis(300));
            assert!(Instant::now() < deadline, "capture-rate finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let mut paths = Vec::new();
        for track in [0_usize, 1] {
            assert_eq!(studio.project.tracks[track].clips.len(), 1);
            let clip = &studio.project.tracks[track].clips[0];
            assert_eq!(clip.start.ticks(), expected_placement.0);
            assert_eq!(clip.duration.ticks(), expected_placement.1);
            let ClipKind::Audio(audio) = &clip.kind else {
                panic!("expected recorded audio clip")
            };
            paths.push(audio.source.clone());
        }
        // The source WAVs remain exactly the 48 kHz capture.
        assert_eq!(read_mono_bits(&paths[0], rate), left.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
        assert_eq!(read_mono_bits(&paths[1], rate), right.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
        assert!(!partial_path(&paths[0]).exists());
        assert!(!partial_path(&paths[1]).exists());
        // No capture-rate asset is placed in the active 96 kHz map; it is
        // retained only in the matching 48 kHz alternate-rate cache.
        for path in &paths {
            assert!(
                !studio.media.contains_key(path),
                "48 kHz finalized take entered the active 96 kHz media cache"
            );
        }
        let (cached_rate, other) = studio
            .media_other_rate
            .as_ref()
            .expect("48 kHz alternate-rate cache");
        assert_eq!(*cached_rate, rate);
        for path in &paths {
            assert_eq!(other[path].asset.id().sample_rate.get(), rate);
        }
        // Stopped monitor acquisition must not switch rates while a take is
        // finalizing.
        drop(fanout);
        assert!(!TEST_TRANSPORT_ENABLED.with(|enabled| enabled.get()));

        // Actual playback at the changed rate must decode/prepare the take at
        // 96 kHz and match a reference graph built from the same resampled WAV.
        let mut reference = Studio::with_sample_rate(switched_rate);
        reference.project = studio.project.clone();
        reference.project.metronome_enabled = false;
        reference.view = View::Arrangement;
        reference.playback_view = View::Arrangement;
        reference.media_loader = MediaLoader::new(dir.dir.join("capture-rate-ref"), true);
        for path in &paths {
            reference.decode_cached(path).unwrap();
            assert_eq!(
                reference.media[path].asset.id().sample_rate.get(),
                switched_rate
            );
        }
        let mut expected_graph = reference.compiled_graph().unwrap();
        let expected_frames: Vec<(u32, u32)> = (0..512)
            .map(|position| {
                let frame = expected_graph.render_frame(position);
                (frame.left.to_bits(), frame.right.to_bits())
            })
            .collect();
        let mut actual_graph = studio.compiled_graph().unwrap();
        for (position, expected) in expected_frames.iter().enumerate() {
            let frame = actual_graph.render_frame(position as u64);
            assert_eq!(
                (frame.left.to_bits(), frame.right.to_bits()),
                *expected,
                "active-rate take differs from the resampled reference at frame {position}"
            );
        }
        for path in &paths {
            let media = studio
                .media
                .get(path)
                .expect("active playback-rate take media");
            assert_eq!(
                media.asset.id().sample_rate.get(),
                switched_rate,
                "active playback cache kept the capture rate"
            );
            assert_eq!(
                media.asset.frame_count(),
                reference.media[path].asset.frame_count(),
                "resampled take duration differs from the reference"
            );
        }
        // Start a real private output stream at 96 kHz and verify the audible
        // onset uses the resampled take.
        studio.settings.preferred_sample_rate = Some(switched_rate);
        install_private_alsa_driver(&mut studio);
        let capture = daw_engine::media::test_gates::arm_next_restart_output_capture(16_384);
        studio.playhead_frame = 0;
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let driver = studio.driver.as_ref().expect("96 kHz playback driver");
        assert_eq!(driver.info().sample_rate, switched_rate);
        let telemetry = Arc::clone(driver.telemetry());
        let deadline = Instant::now() + Duration::from_secs(5);
        while telemetry.arrangement_seek_revision.load(Ordering::Acquire)
            != studio.arrangement_seek_revision
            || telemetry.callbacks.load(Ordering::Acquire) == 0
        {
            assert!(Instant::now() < deadline, "96 kHz playback never processed seek");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(capture.wait_samples(2048, Duration::from_secs(2)));
        let samples = capture.samples();
        let channels = usize::from(driver.info().channels).max(1);
        let block_frames =
            telemetry.health.last_buffer_frames.load(Ordering::Relaxed) as usize;
        let block_len = block_frames.max(1) * channels;
        let expected_pairs: Vec<(f32, f32)> = (0..256)
            .map(|position| {
                let frame = expected_graph.render_frame(position);
                (frame.left, frame.right)
            })
            .collect();
        let mut matched = false;
        for start in (0..samples.len().saturating_sub(expected_pairs.len() * channels))
            .step_by(block_len.max(1))
        {
            let block = &samples[start..];
            if block.len() < expected_pairs.len() * channels {
                break;
            }
            let ok = expected_pairs.iter().enumerate().all(|(index, (left, right))| {
                let base = index * channels;
                (block[base] - *left).abs() < 1e-6
                    && (channels == 1 || (block[base + 1] - *right).abs() < 1e-6)
            });
            if ok {
                matched = true;
                break;
            }
        }
        assert!(
            matched,
            "96 kHz output did not begin with the resampled take at the expected onset"
        );
        assert!(samples.iter().any(|sample| sample.abs() > 0.0));
        drop(capture);
        drop(studio);
    }

    #[test]
    fn jack_rate_requery_during_publication_application_does_not_prepare_synchronously() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let changed_rate = 96_000_u32;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "jack-rate-single-query");
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "jack-rate-single-query.wav",
            120_000,
            0,
            8 * PPQ,
            None,
        );
        studio.settings.media_budget_mb = 512;
        studio.backend = Backend::Jack;
        studio.settings.preferred_sample_rate = None;
        clear_streamed_test_placements(&source);
        daw_engine::media::test_gates::push_test_jack_sample_rates([rate, rate, changed_rate]);
        let gate = PrepGateGuard::media(&source, 1);
        assert!(studio.schedule_publication_monitor_refresh_preserving(None, None));
        let job = studio.publication_rebuild_job.as_ref().expect("monitor job");
        assert!(matches!(job.purpose, PublicationRebuildPurpose::MonitorRefresh));
        assert_eq!(job.expected_sample_rate, rate);
        assert_eq!(
            daw_engine::media::test_gates::test_jack_sample_rate_queries(),
            1,
            "publication snapshot should resolve the opening rate once"
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(300));
            assert!(Instant::now() < deadline, "JACK monitor worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some()
            || studio.publication_rebuild_needed
            || studio.deferred_publication_refresh.is_some()
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(
                Instant::now() < deadline,
                "JACK monitor publication timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(
            studio.sample_rate, rate,
            "publication application re-queried JACK and switched sample rate"
        );
        assert_eq!(
            daw_engine::media::test_gates::test_jack_sample_rate_queries(),
            2,
            "startup must consume the single validated opening rate, not query JACK again"
        );
        let driver = studio.driver.as_ref().expect("monitor driver acquired");
        assert_eq!(driver.info().sample_rate, rate);
        assert_eq!(
            studio.media[&source].asset.id().sample_rate.get(),
            rate,
            "alternate-rate media was prepared synchronously during application"
        );
        assert!(matches!(
            studio.media[&source].asset.as_ref(),
            AudioAsset::Streamed(_)
        ));
        assert!(studio.prepared_live_media_override.is_none());
        drop(studio);
        daw_engine::media::test_gates::push_test_jack_sample_rates(std::iter::empty());
    }

    #[test]
    fn finalizer_rejects_lane_extent_not_matching_committed_endpoint() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) =
            two_armed_audio_studio(rate, "finalizer-extent-mismatch");
        studio.project.tracks[1].armed = false;
        studio.history = ProjectHistory::new(&studio.project);
        let path = next_take_path(1).unwrap();
        let writer = successful_writer_worker(path.clone(), rate, 1);
        let clock = install_result_recording(
            &mut studio,
            vec![path.clone()],
            vec![writer],
            rate,
            Some(PinnedCaptureStream::Test),
        );
        for _ in 0..2 {
            assert!(clock.commit_frame());
        }
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(started.elapsed() < Duration::from_millis(150));
            assert!(Instant::now() < deadline, "extent mismatch finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        let error = studio.error.clone().expect("extent mismatch must be reported");
        assert!(error.contains("recording finalizer integrity check failed"), "{error}");
        assert!(error.contains("1 frames") && error.contains("requires 2 frames"), "{error}");
        assert!(studio.project.tracks.iter().all(|track| track.clips.is_empty()));
        assert_eq!(studio.history.undo_len(), 0);
        assert!(path.exists(), "mismatched take remains saved for inspection");
        drop(studio);
    }

    #[test]
    fn finalizer_spawn_recovery_waits_for_producer_and_rejects_clean_publication() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "finalizer-race");
        let fanout = FakeFanoutGuard::enable().enable_transport();
        studio.playing = false;
        studio.playhead_frame = 0;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let sink = take_fake_fanout_sink();
        let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
        let (stream, callback_tx) = test_pulse_stream();
        studio.recorder.as_mut().unwrap().input_stream = Some(stream);
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let callback = {
            let entered = Arc::clone(&entered);
            let release = Arc::clone(&release);
            let clock = Arc::clone(&clock);
            let bytes = fixture_bytes(rate, 1, 4).2;
            std::thread::spawn(move || {
                let mut sink = sink;
                let mut blocked_once = false;
                TEST_CAPTURE_HOOK.with(|slot| {
                    *slot.borrow_mut() = Some(Box::new(move |point| {
                        if point == (CaptureHookPoint::LaneDelivered { frame: 0 })
                            && !blocked_once
                        {
                            blocked_once = true;
                            entered.store(true, Ordering::Release);
                            let (lock, cvar) = &*release;
                            let mut released = lock.lock().unwrap();
                            while !*released {
                                released = cvar.wait(released).unwrap();
                            }
                        }
                    }));
                });
                let callback_ns = clock.elapsed_ns();
                CaptureSinkCore::write_at(&mut sink, &bytes, callback_ns);
                TEST_CAPTURE_HOOK.with(|slot| *slot.borrow_mut() = None);
                let _ = callback_tx.send(());
            })
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !entered.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "callback never reached lane delivery hook");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(clock.committed_frames(), 1);
        let spawn_failure = FinalizerSpawnFailureGuard::fail();
        let started = Instant::now();
        studio.toggle_recording();
        assert!(
            started.elapsed() < Duration::from_millis(150),
            "Stop blocked on finalizer spawn failure: {:?}",
            started.elapsed()
        );
        assert!(studio.recorder_is_finalizing());
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        for _ in 0..5 {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "spawn-failure recovery blocked UI polling: {:?}",
                started.elapsed()
            );
            assert!(studio.recorder_is_finalizing());
            let preview = Arc::clone(&studio.recorder.as_ref().unwrap().preview);
            let control = preview.control.lock().unwrap();
            let recovery = control
                .finalization
                .as_ref()
                .and_then(|channel| channel.recovery.as_ref())
                .expect("recovery owner retained");
            let slot = recovery.slot.lock().unwrap();
            let work = slot.as_ref().expect("finalizer work retained");
            assert!(
                !work.stop.load(Ordering::Acquire),
                "recovery stopped writers before the callback delivered the committed frame"
            );
            assert!(
                !work.workers_finished(),
                "writers retired before the committed frame reached every lane"
            );
            drop(slot);
            drop(control);
            std::thread::sleep(Duration::from_millis(2));
        }
        // Permit finalizer creation while the callback is still blocked:
        // the retry runs off-thread and blocks closing the stream until the
        // callback delivers the committed frame and retires.
        drop(spawn_failure);
        let started = Instant::now();
        studio.poll_recording_input();
        assert!(
            started.elapsed() < Duration::from_millis(150),
            "retry spawn blocked UI on the blocked callback: {:?}",
            started.elapsed()
        );
        assert!(studio.recorder_is_finalizing());
        std::thread::sleep(Duration::from_millis(10));
        let started = Instant::now();
        studio.poll_recording_input();
        assert!(
            started.elapsed() < Duration::from_millis(150),
            "background finalizer drop blocked UI polling: {:?}",
            started.elapsed()
        );
        assert!(studio.recorder_is_finalizing());
        release_blocked_gate(&release);
        callback.join().unwrap();
        assert_eq!(clock.committed_frames(), 1);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), 1);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "recovered finalizer polling blocked UI: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "spawn-failure recovery timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.recorder.is_none());
        let error = studio.error.clone().expect("recovery warning missing");
        assert!(error.contains("finalizer thread could not start"), "{error}");
        assert!(error.contains("queued recording canceled"), "{error}");
        assert!(
            studio.status.contains("queued recording canceled"),
            "{}",
            studio.status
        );
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        assert_eq!(studio.project.tracks[1].clips.len(), 1);
        for track in &studio.project.tracks {
            let ClipKind::Audio(audio) = &track.clips[0].kind else {
                panic!("audio")
            };
            let wav = hound::WavReader::open(&audio.source).unwrap();
            assert_eq!(
                wav.duration() as u64,
                1,
                "lane extent must match the authoritative committed endpoint"
            );
        }
        assert_eq!(studio.history.undo_len(), 1);
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn finalizer_spawn_failure_does_not_drop_pulse_stream_before_callback_retires() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "finalizer-callback");
        let path = next_take_path(1).unwrap();
        let writer = successful_writer_worker(path.clone(), rate, 128);
        let (stream, callback_tx) = test_pulse_stream();
        let _clock = install_result_recording(
            &mut studio,
            vec![path],
            vec![writer],
            rate,
            Some(stream),
        );
        std::thread::sleep(Duration::from_millis(20));
        let _spawn_failure = FinalizerSpawnFailureGuard::fail();
        let started = Instant::now();
        studio.toggle_recording();
        assert!(
            started.elapsed() < Duration::from_millis(150),
            "Stop blocked on spawn failure: {:?}",
            started.elapsed()
        );
        assert!(studio.recorder_is_finalizing());
        let (stop_watchdog, watchdog_rx) = std::sync::mpsc::channel();
        let watchdog_sender = callback_tx.clone();
        let watchdog = std::thread::spawn(move || {
            if watchdog_rx.recv_timeout(Duration::from_millis(500)).is_err() {
                let _ = watchdog_sender.try_send(());
            }
        });
        for _ in 0..3 {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "polling dropped the stream while callback completion was held: {:?}",
                started.elapsed()
            );
            assert!(studio.recorder_is_finalizing());
            std::thread::sleep(Duration::from_millis(2));
        }
        callback_tx.send(()).unwrap();
        let _ = stop_watchdog.send(());
        watchdog.join().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "retired callback recovery blocked UI: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "callback recovery timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        let error = studio.error.clone().expect("spawn failure must be reported");
        assert!(error.contains("recording finalizer failed"), "{error}");
        assert!(error.contains("finalizer thread could not start"), "{error}");
        assert!(studio.project.tracks.iter().all(|track| track.clips.is_empty()));
        assert_eq!(studio.history.undo_len(), 0);
        drop(studio);
    }

    #[test]
    fn finalizer_spawn_failure_retains_pollable_drain_and_reports_failure() {
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "finalizer-spawn-fail");
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let path = next_take_path(1).unwrap();
        let preview = Arc::new(CapturePreview::new());
        let clock = Arc::new(CaptureClock {
            sample_rate: rate,
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        let stop = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let writer = {
            let gate = Arc::clone(&gate);
            let done = Arc::clone(&done);
            std::thread::spawn(move || -> Result<FinalizedRecording, String> {
                let (lock, cvar) = &*gate;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = cvar.wait(released).unwrap();
                }
                done.store(true, Ordering::Release);
                Err("simulated writer retired".into())
            })
        };
        studio.recorder = Some(ActiveRecording {
            input_stream: Some(PinnedCaptureStream::Test),
            #[cfg(feature = "native-pipewire")]
            native: None,
            tap: None,
            timing: None,
            stop,
            worker: Some(writer),
            dropped: Arc::new(AtomicU64::new(0)),
            path: path.clone(),
            track_id: 1,
            start_frame: 0,
            arm_frame: 0,
            armed_ns: 0,
            clock,
            output_delay_frames: 0,
            calibration: None,
            preview,
            alignment: RecordingAlignment::default(),
            progress_frames: 0,
            progress_at: Instant::now(),
            passes: None,
        });
        let _spawn_failure = FinalizerSpawnFailureGuard::fail();
        let started = Instant::now();
        studio.toggle_recording();
        assert!(
            started.elapsed() < Duration::from_millis(150),
            "Stop joined blocked writers on finalizer spawn failure: {:?}",
            started.elapsed()
        );
        assert!(studio.recorder_is_finalizing());
        assert!(!done.load(Ordering::Acquire));
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        for _ in 0..5 {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "finalizer spawn failure blocked UI polling: {:?}",
                started.elapsed()
            );
            assert!(studio.recorder_is_finalizing());
            assert!(!done.load(Ordering::Acquire));
            std::thread::sleep(Duration::from_millis(2));
        }
        release_blocked_gate(&gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "recovery polling blocked UI: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "spawn-failure recovery timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(done.load(Ordering::Acquire), "blocked writer did not retire");
        let error = studio.error.clone().expect("spawn failure must be reported");
        assert!(error.contains("recording finalizer failed"), "{error}");
        assert!(error.contains("finalizer thread could not start"), "{error}");
        assert!(error.contains("simulated writer retired"), "{error}");
        assert!(error.contains("queued recording canceled"), "{error}");
        assert!(studio.status.contains("queued recording canceled"), "{}", studio.status);
        assert!(studio.project.tracks.iter().all(|track| track.clips.is_empty()));
        assert_eq!(studio.history.undo_len(), 0);
        drop(studio);
    }

    static NEW_RECORDING_TEST_SERIAL: Mutex<()> = Mutex::new(());

    fn write_silent_stereo_wav(path: &Path, rate: u32, frames: usize) {
        let mut wav = hound::WavWriter::create(
            path,
            hound::WavSpec {
                channels: 2,
                sample_rate: rate,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for _ in 0..frames {
            wav.write_sample(0_i16).unwrap();
            wav.write_sample(0_i16).unwrap();
        }
        wav.finalize().unwrap();
    }

    fn add_silent_streamed_test_clip(
        studio: &mut Studio,
        dir: &Path,
        rate: u32,
        name: &str,
        frames: usize,
    ) -> PathBuf {
        let source = dir.join(name);
        write_silent_stereo_wav(&source, rate, frames);
        let cache = dir.join(format!("{name}-cache"));
        studio.media_loader = MediaLoader::new(cache, true).with_resident_threshold(0);
        studio.decode_cached(&source).unwrap();
        assert!(matches!(
            studio.media[&source].asset.as_ref(),
            AudioAsset::Streamed(_)
        ));
        let clip = Clip {
            id: 90,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Audio(AudioClip::new(source.clone())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let mut track = Track::new(30, "Silent streamed", TrackKind::Audio);
        track.clips.push(clip);
        studio.project.tracks.push(track);
        studio.history = ProjectHistory::new(&studio.project);
        source
    }

    fn add_session_test_media(
        studio: &mut Studio,
        dir: &Path,
        rate: u32,
    ) -> (PathBuf, PathBuf) {
        let cached = dir.join("session-cached.wav");
        let uncached = dir.join("session-uncached.wav");
        write_test_stereo_wav(&cached, rate, 80_000);
        write_test_stereo_wav(&uncached, rate, 80_000);
        studio.media_loader =
            MediaLoader::new(dir.join("session-media-cache"), true).with_resident_threshold(0);
        studio.decode_cached(&cached).unwrap();
        assert!(matches!(
            studio.media[&cached].asset.as_ref(),
            AudioAsset::Streamed(_)
        ));
        studio.project.session = Some(daw_core::Session::default());
        let clip = |id: u64, path: PathBuf| Clip {
            id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Audio(AudioClip::new(path)),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let mut track = Track::new(40, "Session media", TrackKind::Audio);
        track.session_slots.insert(1, clip(200, cached.clone()));
        track.session_slots.insert(2, clip(201, uncached.clone()));
        studio.project.tracks.push(track);
        studio.history = ProjectHistory::new(&studio.project);
        (cached, uncached)
    }

    fn started_resident_source_studio(
        rate: u32,
        tag: &str,
    ) -> (Studio, TestTakeDir, PathBuf, fs::File) {
        let (mut studio, dir, _devices) = two_armed_audio_studio(rate, tag);
        let source = dir.dir.join("resident-source.wav");
        write_test_stereo_wav(&source, rate, 160_000);
        let cache = dir.dir.join("resident-cache");
        studio.media_loader = MediaLoader::new(cache.clone(), true);
        studio.decode_cached(&source).unwrap();
        assert!(matches!(studio.media[&source].asset.as_ref(), AudioAsset::Resident(_)));
        let mut media_track = Track::new(30, "Resident", TrackKind::Audio);
        media_track.clips.push(Clip {
            id: 90,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Audio(AudioClip::new(source.clone())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks.push(media_track);
        studio.history = ProjectHistory::new(&studio.project);
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        studio.settings.media_budget_mb = 1;
        let lock_path = fs::read_dir(&cache)
            .unwrap()
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                (path.extension().and_then(|ext| ext.to_str()) == Some("lock")).then_some(path)
            })
            .next()
            .expect("resident media created a cache lock");
        let held = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        held.lock().unwrap();
        (studio, dir, source, held)
    }

    #[test]
    fn queued_recording_uses_one_saved_map_plan_for_engine_gate_and_clip_placement() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        use daw_core::time::{Tempo, TempoMap};
        let rate = 48_000_u32;
        let saved_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let followed = daw_engine::midi_clock::followed_map(
            &saved_map,
            MusicalTime::from_ticks(960),
            Tempo::from_bpm(60.0).unwrap(),
        )
        .unwrap();
        let tick = 1_920;
        let followed_cursor = followed
            .sample_frame_at(MusicalTime::from_ticks(tick), rate)
            .unwrap();
        let saved_cursor = saved_map
            .sample_frame_at(MusicalTime::from_ticks(tick), rate)
            .unwrap();
        assert_eq!(saved_cursor, 48_000);
        assert_ne!(followed_cursor, saved_cursor);
        let (mut studio, _dir, _devices) =
            two_armed_audio_studio(rate, "queued-followed-plan");
        studio.project.tempo_map = saved_map.clone();
        studio.history = ProjectHistory::new(&studio.project);
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let fanout = FakeFanoutGuard::enable();
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let first_clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
        let (_, _, first_bytes) = fixture_bytes(rate, 1, 64);
        let first_ns = first_clock.elapsed_ns().saturating_add(1);
        CaptureSinkCore::write_at(&mut sink, &first_bytes, first_ns);
        drop(sink);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        studio.adopt_followed_map(followed.clone());
        studio.playhead_frame = followed_cursor;
        studio.toggle_recording();
        let queued = studio
            .recorder
            .as_ref()
            .unwrap()
            .preview
            .control
            .lock()
            .unwrap()
            .queued
            .clone()
            .expect("queued intent");
        assert_eq!(queued.cursor_frame, followed_cursor);
        assert_eq!(queued.resolved_cursor_frame, saved_cursor);
        assert_eq!(queued.plan.play_from, saved_cursor);
        assert_eq!(queued.plan.start, saved_cursor);
        assert_eq!(queued.plan.end, None);
        assert!(queued.plan.count_in.is_none());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !(studio
            .recorder
            .as_ref()
            .is_some_and(|recording| !recording.preview.is_finalizing())
            && studio
                .recorder
                .as_ref()
                .is_some_and(|recording| recording.timing.is_some()))
        {
            studio.poll_recording_input();
            if studio.error.is_some() && studio.recorder.is_none() {
                panic!("queued followed recording failed: {:?}", studio.error);
            }
            assert!(
                Instant::now() < deadline,
                "queued followed recording timed out: {:?} {} {:?}",
                studio.error,
                studio.status,
                studio.playhead_frame
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(studio.error, None);
        assert!(studio.playing);
        assert!(
            studio.external_clock.applied.is_none(),
            "queued restart must compile the saved project map"
        );
        assert_eq!(studio.playhead_frame, saved_cursor);
        let recording_plan = studio.recorder.as_ref().unwrap().timing.unwrap();
        assert_eq!(recording_plan.start, saved_cursor);
        assert_eq!(studio.recorder.as_ref().unwrap().start_frame, saved_cursor);
        let telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
        let deadline = Instant::now() + Duration::from_secs(5);
        while telemetry.recording_start.load(Ordering::Acquire) == 0
            || telemetry.rendered_frames.load(Ordering::Acquire)
                < telemetry.recording_start.load(Ordering::Acquire).saturating_add(4)
        {
            assert!(
                Instant::now() < deadline,
                "engine never reached recording gate: start={} rendered={}",
                telemetry.recording_start.load(Ordering::Acquire),
                telemetry.rendered_frames.load(Ordering::Acquire)
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let start_engine = telemetry.recording_start.load(Ordering::Acquire) - 1;
        let rendered = telemetry.rendered_frames.load(Ordering::Acquire);
        assert!(
            start_engine <= rendered,
            "recording gate scheduled at {start_engine} beyond rendered {rendered}"
        );
        assert!(
            rendered.saturating_sub(start_engine) < 24_000,
            "queued recording kept an unexpected pre-roll: gate {start_engine}, rendered {rendered}"
        );
        let mut sink = take_fake_fanout_sink();
        let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
        let snapshot = telemetry.live_clock().expect("live clock");
        let start = telemetry.recording_start.load(Ordering::Acquire) - 1;
        let delay_ns =
            (telemetry.predicted_playback_delay_us.load(Ordering::Relaxed) as f64 * 1000.0).round()
                as i128;
        let delta = (i128::from(start) - i128::from(snapshot.clock.ref_frame)) * 1_000_000_000
            / i128::from(rate);
        let desired_stamp = (snapshot.clock.ref_ns.round() as i128 + delta + delay_ns).max(0) as u64;
        let callback_ns = desired_stamp.saturating_sub(clock.live_origin_ns);
        let marker_left = 0.25_f32;
        let marker_right = -0.5_f32;
        let marker_bytes = constant_stereo_bytes(4_096, marker_left, marker_right);
        CaptureSinkCore::write_at(&mut sink, &marker_bytes, callback_ns);
        drop(sink);
        assert!(clock.committed_frames() > 0, "timed marker was not accepted");
        let padding = clock.timed_first_offset.load(Ordering::Acquire) as usize;
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some()
            || studio.publication_rebuild_job.is_some()
            || studio.publication_refresh_pending.is_some()
        {
            studio.poll_recording_input();
            assert!(
                Instant::now() < deadline,
                "queued take finalization timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.project.tracks[0].clips.len(), 2, "{:?}", studio.error);
        let clip = &studio.project.tracks[0].clips[1];
        assert_eq!(clip.start.ticks(), tick);
        let ClipKind::Audio(audio) = &clip.kind else {
            panic!("audio")
        };
        let bits = read_mono_bits(&audio.source, rate);
        assert!(!bits.is_empty());
        let prefix = bits.iter().take_while(|bits| **bits == 0).count();
        assert_eq!(prefix, padding);
        assert!(bits.len() > prefix, "marker PCM was not decoded into the take");
        assert!(bits[prefix..].iter().all(|bits| *bits == marker_left.to_bits()));
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn queued_recording_cancels_on_preferred_rate_change_and_refreshes_backing_media() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let new_rate = 96_000_u32;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "queued-rate-change");
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "rate-change-backing.wav",
            120_000,
            0,
            8 * PPQ,
            None,
        );
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let fanout = FakeFanoutGuard::enable();
        let gate = PrepGateGuard::media(&source, 2);
        studio.playhead_frame = 48_000;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
        let (_, _, bytes) = fixture_bytes(rate, 1, 128);
        let callback_ns = clock.elapsed_ns().saturating_add(1);
        CaptureSinkCore::write_at(&mut sink, &bytes, callback_ns);
        drop(sink);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        studio.toggle_recording();
        assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(started.elapsed() < Duration::from_secs(5));
            assert!(Instant::now() < deadline, "rate finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.pending_queued_resume.is_some());
        assert!(studio.publication_rebuild_job.is_some());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_secs(5));
            assert!(Instant::now() < deadline, "rate worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        studio.set_preferred_sample_rate(Some(new_rate));
        assert_eq!(studio.sample_rate, new_rate);
        assert!(studio.pending_queued_resume.is_none());
        assert!(studio.error.as_deref().is_some_and(|error| {
            error.contains("queued recording canceled") && error.contains("sample rate")
        }), "{:?}", studio.error);
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some()
            || studio.publication_rebuild_needed
            || studio.deferred_publication_refresh.is_some()
            || studio.publication_refresh_pending.is_some()
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "rate publication poll blocked UI: {:?}",
                started.elapsed()
            );
            assert!(
                Instant::now() < deadline,
                "rate publication timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.playing, "{:?}", studio.error);
        assert!(studio.driver.is_some());
        assert!(studio.recorder.is_none(), "queued take started after rate change");
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        let media = studio.media.get(&source).expect("backing source at new rate");
        assert_eq!(media.asset.id().sample_rate.get(), new_rate);
        assert!(matches!(media.asset.as_ref(), AudioAsset::Streamed(_)));
        assert_eq!(
            studio.media_transport.as_ref().map(|(rate, _)| *rate),
            Some(new_rate)
        );
        studio.project.tracks[0].clips.clear();
        let mut actual = studio.compiled_graph().unwrap();
        let mut reference = Studio::with_sample_rate(new_rate);
        reference.project = studio.project.clone();
        reference.project.metronome_enabled = false;
        reference.view = View::Arrangement;
        reference.playback_view = View::Arrangement;
        reference.media_loader =
            MediaLoader::new(dir.dir.join("rate-ref-cache"), true).with_resident_threshold(0);
        reference.decode_cached(&source).unwrap();
        reference.playhead_frame = 48_000;
        let mut expected = reference.compiled_graph().unwrap();
        let mut nonzero = false;
        for position in 48_000..48_000 + 512 {
            let actual_frame = actual.render_frame(position);
            let expected_frame = expected.render_frame(position);
            assert_eq!(
                (actual_frame.left.to_bits(), actual_frame.right.to_bits()),
                (expected_frame.left.to_bits(), expected_frame.right.to_bits()),
                "backing PCM differs at new rate frame {position}"
            );
            nonzero |= actual_frame.left != 0.0 || actual_frame.right != 0.0;
        }
        assert!(nonzero, "backing source is silent after rate change");
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn queued_recording_plan_change_cancels_and_revert_cannot_resurrect_it() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        for case in ["count-in", "punch"] {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, &format!("queued-plan-{case}"));
            let source = add_streamed_test_clip(
                &mut studio,
                &dir.dir,
                rate,
                &format!("plan-change-{case}.wav"),
                120_000,
                0,
                8 * PPQ,
                None,
            );
            studio.settings.media_budget_mb = 512;
            install_private_alsa_driver(&mut studio);
            studio.start_playback();
            assert!(studio.playing, "{case}: {:?}", studio.error);
            clear_streamed_test_placements(&source);
            clear_streamed_test_playheads(&source);
            let fanout = FakeFanoutGuard::enable();
            let gate = PrepGateGuard::media(&source, 2);
            studio.playhead_frame = 48_000;
            let original_count_in = studio.project.count_in_bars;
            let original_punch = studio.project.punch_range;
            let active_punch = daw_core::ArrangementLoop {
                start: MusicalTime::from_ticks(PPQ),
                end: MusicalTime::from_ticks(3 * PPQ),
                enabled: true,
            };
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "{case}: {:?}", studio.error);
            if case == "punch" {
                studio.project.punch_range = Some(active_punch);
                studio.note_recording_plan_changed();
            }
            let mut sink = take_fake_fanout_sink();
            let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
            let (_, _, bytes) = fixture_bytes(rate, 1, 128);
            let callback_ns = clock.elapsed_ns().saturating_add(1);
            CaptureSinkCore::write_at(&mut sink, &bytes, callback_ns);
            drop(sink);
            let before_compiles = studio.graph_compiles;
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            studio.toggle_recording();
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some() {
                let started = Instant::now();
                studio.poll_recording_input();
                assert!(started.elapsed() < Duration::from_millis(300));
                assert!(Instant::now() < deadline, "{case}: finalization timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{case}: {:?}", studio.error);
            assert!(studio.pending_queued_resume.is_some(), "{case}: queued intent missing");
            assert!(studio.publication_rebuild_job.is_some(), "{case}: publication job missing");
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(500),
                    "{case}: queued media prep blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(Instant::now() < deadline, "{case}: queued worker never blocked");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(matches!(
                studio.publication_rebuild_job.as_ref().map(|job| job.purpose),
                Some(PublicationRebuildPurpose::QueuedMedia)
            ));
            assert!(studio.pending_queued_resume.is_some());
            let revision_before = studio.recording_plan_revision;
            // Toggle and restore the plan while the worker is still blocked:
            // cancellation must happen at the mutation, not only when the
            // worker eventually returns.
            match case {
                "count-in" => {
                    studio.cycle_count_in_bars();
                    assert!(
                        studio.pending_queued_resume.is_none(),
                        "{case}: temporary count-in change did not cancel queued take"
                    );
                    let error = studio.error.clone().expect("plan change must cancel queued take");
                    assert!(error.contains("queued recording canceled"), "{case}: {error}");
                    assert!(error.contains("recording plan changed"), "{case}: {error}");
                    assert!(studio.status.contains("queued recording canceled"), "{}", studio.status);
                    while studio.count_in_bars() != original_count_in {
                        studio.cycle_count_in_bars();
                    }
                    assert_eq!(studio.project.count_in_bars, original_count_in);
                }
                "punch" => {
                    studio.toggle_punch_range();
                    assert!(
                        studio.pending_queued_resume.is_none(),
                        "{case}: temporary punch change did not cancel queued take"
                    );
                    let error = studio.error.clone().expect("plan change must cancel queued take");
                    assert!(error.contains("queued recording canceled"), "{case}: {error}");
                    assert!(error.contains("recording plan changed"), "{case}: {error}");
                    assert!(studio.status.contains("queued recording canceled"), "{}", studio.status);
                    studio.toggle_punch_range();
                    assert_eq!(studio.project.punch_range, Some(active_punch));
                }
                _ => unreachable!(),
            }
            assert!(studio.pending_queued_resume.is_none());
            assert!(studio.recording_plan_revision > revision_before);
            assert!(studio.recorder.is_none(), "{case}: canceled take started before worker release");
            drop(gate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some()
                || studio.publication_rebuild_needed
                || studio.deferred_publication_refresh.is_some()
                || studio.publication_refresh_pending.is_some()
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(500),
                    "{case}: plan-change publication poll blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    Instant::now() < deadline,
                    "{case}: plan-change publication timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.recorder.is_none(), "{case}: canceled take started");
            assert!(studio.playing, "{case}: {:?}", studio.error);
            assert!(studio.driver.is_some(), "{case}: first-take refresh left no driver");
            assert!(studio.graph_compiles > before_compiles, "{case}: first take was not refreshed");
            assert_eq!(studio.project.tracks[0].clips.len(), 1);
            let placements_after_cancel = streamed_test_placements(&source).len();
            assert!(
                (2..=3).contains(&placements_after_cancel),
                "{case}: unexpected repeated preparation count {placements_after_cancel}"
            );
            // Reverting to the original plan must not resurrect the canceled take.
            studio.project.count_in_bars = original_count_in;
            studio.project.punch_range = original_punch;
            let error_after_cancel = studio.error.clone();
            for _ in 0..30 {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(150),
                    "{case}: post-revert poll blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(studio.recorder.is_none(), "{case}: canceled take resurrected");
                assert!(studio.pending_queued_resume.is_none());
                assert!(studio.publication_rebuild_job.is_none());
                assert!(!studio.publication_rebuild_needed);
                assert!(studio.deferred_publication_refresh.is_none());
                assert_eq!(
                    streamed_test_placements(&source).len(),
                    placements_after_cancel,
                    "{case}: preparation loop restarted after reverting the plan"
                );
                assert_eq!(studio.error, error_after_cancel);
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(studio.project.tracks[0].clips.len(), 1);
            drop(studio);
            drop(fanout);
        }
    }

    #[test]
    fn tempo_and_meter_edits_cancel_pending_queued_recording() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        for case in ["tempo", "meter"] {
            let (mut studio, _dir, _devices, _source, held) =
                resident_publication_studio(rate, &format!("plan-edit-{case}"));
            let fanout = prepare_blocked_queued_publication(&mut studio, rate, true);
            assert!(studio.pending_queued_resume.is_some());
            let revision_before = studio.recording_plan_revision;
            match case {
                "tempo" => studio.apply_tempo_lane_edit(TempoLaneEdit::Point {
                    original: None,
                    at: MusicalTime::ZERO,
                    bpm: 90.0,
                }),
                "meter" => assert!(studio.set_time_signature(3, 4)),
                _ => unreachable!(),
            }
            assert!(
                studio.pending_queued_resume.is_none(),
                "{case}: tempo/meter edit left queued intent pending"
            );
            assert!(studio.recording_plan_revision > revision_before);
            let error = studio.error.clone().expect("plan change must report cancellation");
            assert!(error.contains("queued recording canceled"), "{case}: {error}");
            assert!(error.contains("recording plan changed"), "{case}: {error}");
            drop(held);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some()
                || studio.publication_rebuild_needed
                || studio.deferred_publication_refresh.is_some()
                || studio.publication_refresh_pending.is_some()
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(500));
                assert!(
                    Instant::now() < deadline,
                    "{case}: cleanup timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.recorder.is_none());
            drop(studio);
            drop(fanout);
        }
    }

    #[test]
    fn output_device_and_jack_default_changes_cancel_queued_recording() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        // ALSA output selection at the same sample rate while playing.
        {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, "queued-alsa-output");
            studio.settings.config_dir = Some(dir.dir.join("config"));
            let source = add_streamed_test_clip(
                &mut studio,
                &dir.dir,
                rate,
                "alsa-output-backing.wav",
                120_000,
                0,
                8 * PPQ,
                None,
            );
            studio.settings.media_budget_mb = 512;
            install_private_alsa_driver(&mut studio);
            studio.start_playback();
            assert!(studio.playing, "{:?}", studio.error);
            clear_streamed_test_placements(&source);
            clear_streamed_test_playheads(&source);
            let fanout = FakeFanoutGuard::enable();
            let gate = PrepGateGuard::media(&source, 2);
            studio.playhead_frame = 48_000;
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "{:?}", studio.error);
            let mut sink = take_fake_fanout_sink();
            let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
            let (_, _, bytes) = fixture_bytes(rate, 1, 128);
            let callback_ns = clock.elapsed_ns().saturating_add(1);
            CaptureSinkCore::write_at(&mut sink, &bytes, callback_ns);
            drop(sink);
            let before_compiles = studio.graph_compiles;
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            studio.toggle_recording();
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some() {
                studio.poll_recording_input();
                assert!(Instant::now() < deadline, "ALSA queued finalization timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{:?}", studio.error);
            assert!(studio.pending_queued_resume.is_some());
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                studio.poll_publication_live_rebuild();
                assert!(Instant::now() < deadline, "ALSA queued worker never blocked");
                std::thread::sleep(Duration::from_millis(1));
            }
            let generation = studio.audio_reconfig_generation;
            let routes_before: Vec<_> = studio
                .project
                .tracks
                .iter()
                .map(|track| (track.record_input_id.clone(), track.record_input.clone()))
                .collect();
            let new_output = studio
                .current_audio_driver()
                .and_then(|driver| driver.info().device_id.parse::<cpal::DeviceId>().ok())
                .or_else(|| Some(cpal::DeviceId::new(cpal::HostId::Alsa, "default")));
            studio.set_alsa_output(new_output.clone());
            assert_eq!(studio.settings.alsa_output, new_output);
            assert!(studio.pending_queued_resume.is_none());
            assert!(studio.audio_reconfig_generation > generation);
            let error = studio.error.clone().expect("ALSA route change must cancel queued take");
            assert!(error.contains("queued recording canceled"), "{error}");
            assert!(error.contains("ALSA output device changed"), "{error}");
            assert!(studio.status.contains("queued recording canceled"), "{}", studio.status);
            let routes_after: Vec<_> = studio
                .project
                .tracks
                .iter()
                .map(|track| (track.record_input_id.clone(), track.record_input.clone()))
                .collect();
            assert_eq!(routes_after, routes_before, "capture source changed");
            drop(gate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some()
                || studio.publication_rebuild_needed
                || studio.deferred_publication_refresh.is_some()
                || studio.publication_refresh_pending.is_some()
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(500),
                    "ALSA publication poll blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    Instant::now() < deadline,
                    "ALSA publication timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.recorder.is_none(), "queued take started after ALSA route change");
            assert!(studio.playing, "{:?}", studio.error);
            assert!(studio.driver.is_some());
            assert!(studio.graph_compiles > before_compiles);
            assert_eq!(
                studio
                    .project
                    .tracks
                    .iter()
                    .map(|track| track.clips.len())
                    .sum::<usize>(),
                3
            );
            drop(studio);
            drop(fanout);
        }
        // JACK default connections restored while stopped with a queued take.
        {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, "queued-jack-default");
            studio.settings.config_dir = Some(dir.dir.join("config"));
            let source = add_streamed_test_clip(
                &mut studio,
                &dir.dir,
                rate,
                "jack-default-backing.wav",
                120_000,
                0,
                8 * PPQ,
                None,
            );
            studio.settings.media_budget_mb = 512;
            install_private_alsa_driver(&mut studio);
            studio.start_playback();
            assert!(studio.playing, "{:?}", studio.error);
            clear_streamed_test_placements(&source);
            clear_streamed_test_playheads(&source);
            let fanout = FakeFanoutGuard::enable().enable_transport();
            let gate = PrepGateGuard::media(&source, 1);
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "{:?}", studio.error);
            let mut sink = take_fake_fanout_sink();
            let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
            let (_, _, bytes) = fixture_bytes(rate, 1, 128);
            let callback_ns = clock.elapsed_ns().saturating_add(1);
            CaptureSinkCore::write_at(&mut sink, &bytes, callback_ns);
            drop(sink);
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            studio.stop_playback();
            assert!(!studio.playing);
            studio.toggle_recording();
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some() {
                studio.poll_recording_input();
                assert!(Instant::now() < deadline, "JACK queued finalization timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{:?}", studio.error);
            assert!(studio.pending_queued_resume.is_some());
            assert!(studio.publication_rebuild_job.is_some());
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                studio.poll_publication_live_rebuild();
                assert!(Instant::now() < deadline, "JACK queued worker never blocked");
                std::thread::sleep(Duration::from_millis(1));
            }
            studio.backend = Backend::Jack;
            studio.audio_health.pinned_output =
                Some(cpal::DeviceId::new(cpal::HostId::Jack, "output"));
            studio.audio_health.lost_device = Some(LostOutput {
                id: Some(cpal::DeviceId::new(cpal::HostId::Jack, "output")),
                label: "JACK Output".into(),
                backend: Backend::Jack,
                jack_route: None,
            });
            let generation = studio.audio_reconfig_generation;
            let capture_before = studio.capture_devices.clone();
            let routes_before: Vec<_> = studio
                .project
                .tracks
                .iter()
                .map(|track| (track.record_input_id.clone(), track.record_input.clone(), track.armed))
                .collect();
            studio.use_jack_default_connections();
            assert!(studio.pending_queued_resume.is_none());
            assert!(studio.audio_reconfig_generation > generation);
            assert!(studio.audio_health.pinned_output.is_none());
            assert!(studio.audio_health.lost_device.is_none());
            let error = studio.error.clone().expect("JACK default restoration must cancel queued take");
            assert!(error.contains("queued recording canceled"), "{error}");
            assert!(error.contains("JACK output connections changed"), "{error}");
            assert!(studio.status.contains("queued recording canceled"), "{}", studio.status);
            assert_eq!(studio.capture_devices.is_some(), capture_before.is_some());
            let routes_after: Vec<_> = studio
                .project
                .tracks
                .iter()
                .map(|track| (track.record_input_id.clone(), track.record_input.clone(), track.armed))
                .collect();
            assert_eq!(routes_after, routes_before, "capture peers or arming changed");
            drop(gate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some()
                || studio.publication_rebuild_needed
                || studio.deferred_publication_refresh.is_some()
                || studio.publication_refresh_pending.is_some()
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(500),
                    "JACK publication poll blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    Instant::now() < deadline,
                    "JACK publication timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.recorder.is_none(), "queued take started after JACK default restoration");
            assert_eq!(
                studio
                    .project
                    .tracks
                    .iter()
                    .map(|track| track.clips.len())
                    .sum::<usize>(),
                3
            );
            drop(studio);
            drop(fanout);
        }
    }

    #[test]
    fn physical_output_and_jack_connect_changes_cancel_queued_recording() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        // Physical master output pair change while a queued take prepares.
        {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, "queued-physical-output");
            studio.settings.config_dir = Some(dir.dir.join("config"));
            let source = add_streamed_test_clip(
                &mut studio,
                &dir.dir,
                rate,
                "physical-output-backing.wav",
                120_000,
                0,
                8 * PPQ,
                None,
            );
            studio.settings.media_budget_mb = 512;
            install_private_alsa_driver(&mut studio);
            studio.start_playback();
            assert!(studio.playing, "{:?}", studio.error);
            clear_streamed_test_placements(&source);
            clear_streamed_test_playheads(&source);
            let fanout = FakeFanoutGuard::enable();
            let gate = PrepGateGuard::media(&source, 2);
            studio.playhead_frame = 48_000;
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "{:?}", studio.error);
            let mut sink = take_fake_fanout_sink();
            let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
            let (_, _, bytes) = fixture_bytes(rate, 1, 128);
            let callback_ns = clock.elapsed_ns().saturating_add(1);
            CaptureSinkCore::write_at(&mut sink, &bytes, callback_ns);
            drop(sink);
            let before_compiles = studio.graph_compiles;
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            studio.toggle_recording();
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some() {
                studio.poll_recording_input();
                assert!(Instant::now() < deadline, "physical-output finalization timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{:?}", studio.error);
            assert!(studio.pending_queued_resume.is_some());
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                studio.poll_publication_live_rebuild();
                assert!(Instant::now() < deadline, "physical-output worker never blocked");
                std::thread::sleep(Duration::from_millis(1));
            }
            let generation = studio.audio_reconfig_generation;
            let routes_before: Vec<_> = studio
                .project
                .tracks
                .iter()
                .map(|track| (track.record_input_id.clone(), track.record_input.clone(), track.armed))
                .collect();
            set_test_hardware_output_device(Some((
                cpal::DeviceId::new(cpal::HostId::Alsa, "test-output"),
                4,
            )));
            studio.set_hardware_output(None, Some(1));
            set_test_hardware_output_device(None);
            assert_eq!(studio.hardware_outputs.master, Some(1));
            assert!(studio.pending_queued_resume.is_none());
            assert!(studio.audio_reconfig_generation > generation);
            let error = studio.error.clone().expect("physical output change must cancel queued take");
            assert!(error.contains("queued recording canceled"), "{error}");
            assert!(error.contains("physical output route changed"), "{error}");
            assert!(studio.status.contains("queued recording canceled"), "{}", studio.status);
            let routes_after: Vec<_> = studio
                .project
                .tracks
                .iter()
                .map(|track| (track.record_input_id.clone(), track.record_input.clone(), track.armed))
                .collect();
            assert_eq!(routes_after, routes_before, "capture route or arming changed");
            // Restore the default physical route before releasing the worker.
            studio.set_hardware_output(None, None);
            drop(gate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some()
                || studio.publication_rebuild_needed
                || studio.deferred_publication_refresh.is_some()
                || studio.publication_refresh_pending.is_some()
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(500));
                assert!(
                    Instant::now() < deadline,
                    "physical-output publication timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.recorder.is_none(), "queued take started after physical output change");
            assert!(studio.playing, "{:?}", studio.error);
            assert!(studio.driver.is_some());
            assert!(studio.graph_compiles > before_compiles);
            assert_eq!(
                studio.project.tracks.iter().map(|track| track.clips.len()).sum::<usize>(),
                3
            );
            drop(studio);
            drop(fanout);
        }
        // JACK CONNECT on an unpatched route while stopped with a queued take.
        {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, "queued-jack-connect");
            studio.settings.config_dir = Some(dir.dir.join("config"));
            let source = add_streamed_test_clip(
                &mut studio,
                &dir.dir,
                rate,
                "jack-connect-backing.wav",
                120_000,
                0,
                8 * PPQ,
                None,
            );
            studio.settings.media_budget_mb = 512;
            install_private_alsa_driver(&mut studio);
            studio.start_playback();
            assert!(studio.playing, "{:?}", studio.error);
            clear_streamed_test_placements(&source);
            clear_streamed_test_playheads(&source);
            let fanout = FakeFanoutGuard::enable().enable_transport();
            let gate = PrepGateGuard::media(&source, 1);
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "{:?}", studio.error);
            let mut sink = take_fake_fanout_sink();
            let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
            let (_, _, bytes) = fixture_bytes(rate, 1, 128);
            let callback_ns = clock.elapsed_ns().saturating_add(1);
            CaptureSinkCore::write_at(&mut sink, &bytes, callback_ns);
            drop(sink);
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            studio.stop_playback();
            assert!(!studio.playing);
            studio.toggle_recording();
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some() {
                studio.poll_recording_input();
                assert!(Instant::now() < deadline, "JACK connect finalization timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{:?}", studio.error);
            assert!(studio.pending_queued_resume.is_some());
            assert!(studio.publication_rebuild_job.is_some());
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                studio.poll_publication_live_rebuild();
                assert!(Instant::now() < deadline, "JACK connect worker never blocked");
                std::thread::sleep(Duration::from_millis(1));
            }
            let generation = studio.audio_reconfig_generation;
            let routes_before: Vec<_> = studio
                .project
                .tracks
                .iter()
                .map(|track| (track.record_input_id.clone(), track.record_input.clone(), track.armed))
                .collect();
            // A failed connect does not invalidate queued intent.
            assert!(!studio.apply_jack_connect_result(Err("simulated jack connect failure".into())));
            assert!(studio.pending_queued_resume.is_some());
            assert_eq!(studio.audio_reconfig_generation, generation);
            assert!(studio.error.as_deref().is_some_and(|error| error.contains("simulated jack connect failure")));
            // A successful CONNECT changes the route and cancels the take.
            assert!(studio.apply_jack_connect_result(Ok(())));
            assert!(studio.pending_queued_resume.is_none());
            assert!(studio.audio_reconfig_generation > generation);
            let error = studio.error.clone().expect("JACK connect must cancel queued take");
            assert!(error.contains("queued recording canceled"), "{error}");
            assert!(error.contains("JACK output connections changed"), "{error}");
            assert!(studio.status.contains("queued recording canceled"), "{}", studio.status);
            let routes_after: Vec<_> = studio
                .project
                .tracks
                .iter()
                .map(|track| (track.record_input_id.clone(), track.record_input.clone(), track.armed))
                .collect();
            assert_eq!(routes_after, routes_before, "capture route or arming changed");
            drop(gate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some()
                || studio.publication_rebuild_needed
                || studio.deferred_publication_refresh.is_some()
                || studio.publication_refresh_pending.is_some()
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(started.elapsed() < Duration::from_millis(500));
                assert!(
                    Instant::now() < deadline,
                    "JACK connect publication timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.recorder.is_none(), "queued take started after JACK connect");
            assert_eq!(
                studio.project.tracks.iter().map(|track| track.clips.len()).sum::<usize>(),
                3
            );
            drop(studio);
            drop(fanout);
        }
    }

    #[test]
    fn queued_recording_cancels_on_auto_server_rate_update_before_application() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "queued-auto-rate");
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "auto-rate-backing.wav",
            120_000,
            0,
            8 * PPQ,
            None,
        );
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        studio.backend = Backend::PulseAudio;
        studio.settings.preferred_sample_rate = None;
        studio.audio_health.server_rate = Some(rate);
        let fanout = FakeFanoutGuard::enable();
        let gate = PrepGateGuard::media(&source, 2);
        studio.playhead_frame = 48_000;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
        let (_, _, bytes) = fixture_bytes(rate, 1, 128);
        let callback_ns = clock.elapsed_ns().saturating_add(1);
        CaptureSinkCore::write_at(&mut sink, &bytes, callback_ns);
        drop(sink);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        studio.toggle_recording();
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "auto-rate finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            studio.poll_publication_live_rebuild();
            assert!(Instant::now() < deadline, "auto-rate worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        studio.apply_device_probe(DeviceProbe {
            jack_destination: None,
            jack_without_cards: false,
            jack_capture_channels: None,
            outputs: None,
            server_rate: Some(96_000),
            server_default: None,
            #[cfg(feature = "native-pipewire")]
            pipewire_reachable: None,
            returned_output: None,
            returned_capture: None,
            pending_output: None,
            output_loss: None,
        });
        assert!(studio.pending_queued_resume.is_none());
        assert!(studio.error.as_deref().is_some_and(|error| {
            error.contains("queued recording canceled") && error.contains("sample rate")
        }), "{:?}", studio.error);
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some()
            || studio.publication_rebuild_needed
            || studio.deferred_publication_refresh.is_some()
            || studio.publication_refresh_pending.is_some()
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_secs(5));
            assert!(
                Instant::now() < deadline,
                "auto-rate publication timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.playing, "{:?}", studio.error);
        assert!(studio.recorder.is_none(), "queued take started after AUTO rate update");
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        let media = studio.media.get(&source).expect("backing source retained");
        assert_eq!(media.asset.id().sample_rate.get(), rate);
        assert_eq!(
            studio.media_transport.as_ref().map(|(rate, _)| *rate),
            Some(rate)
        );
        let mut graph = studio.compiled_graph().unwrap();
        let mut reference = Studio::with_sample_rate(rate);
        reference.project = studio.project.clone();
        reference.project.metronome_enabled = false;
        reference.view = View::Arrangement;
        reference.playback_view = View::Arrangement;
        reference.media_loader =
            MediaLoader::new(dir.dir.join("auto-rate-ref-cache"), true).with_resident_threshold(0);
        reference.decode_cached(&source).unwrap();
        reference.playhead_frame = 48_000;
        let mut expected = reference.compiled_graph().unwrap();
        let mut nonzero = false;
        for position in 48_000..48_000 + 256 {
            let actual_frame = graph.render_frame(position);
            let expected_frame = expected.render_frame(position);
            assert_eq!(
                (actual_frame.left.to_bits(), actual_frame.right.to_bits()),
                (expected_frame.left.to_bits(), expected_frame.right.to_bits())
            );
            nonzero |= actual_frame.left != 0.0 || actual_frame.right != 0.0;
        }
        assert!(nonzero, "backing source was skipped after AUTO rate update");
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn queued_cancel_refreshes_first_take_live_graph_asynchronously() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "queued-cancel-refresh");
        let source =
            add_silent_streamed_test_clip(&mut studio, &dir.dir, rate, "cancel-refresh.wav", 120_000);
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let fanout = FakeFanoutGuard::enable();
        let gate = PrepGateGuard::media(&source, 2);
        studio.playhead_frame = 0;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
        let (_, _, bytes) = fixture_bytes(rate, 1, 96_000);
        let callback_ns = clock.elapsed_ns().saturating_add(1);
        CaptureSinkCore::write_at(&mut sink, &bytes, callback_ns);
        drop(sink);
        let before_compiles = studio.graph_compiles;
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        studio.toggle_recording();
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(started.elapsed() < Duration::from_secs(5));
            assert!(Instant::now() < deadline, "cancel refresh finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.pending_queued_resume.is_some());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_secs(5));
            assert!(Instant::now() < deadline, "queued worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.pending_queued_resume.is_some());
        assert!(matches!(
            studio.publication_rebuild_job.as_ref().map(|job| job.purpose),
            Some(PublicationRebuildPurpose::QueuedMedia)
        ));
        let ctx = eg_test_context();
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| studio.poll_track_input(ctx),
        );
        assert!(studio.pending_queued_resume.is_none());
        let clip_start = studio.project.tracks[0].clips[0].start.ticks();
        let clip_frame = studio.tick_to_frame(clip_start);
        studio.toggle_arm(1);
        studio.toggle_arm(2);
        let seek_frame = clip_frame.saturating_add(1_000);
        studio.seek_to_frame(seek_frame);
        assert!(studio.playing);
        let telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
        let swaps_before = telemetry.graph_swaps.load(Ordering::Acquire);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some()
            || studio.publication_refresh_pending.is_some()
            || studio.publication_rebuild_needed
            || studio.deferred_publication_refresh.is_some()
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "cancel refresh poll blocked UI: {:?}",
                started.elapsed()
            );
            assert!(
                Instant::now() < deadline,
                "cancel refresh timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.graph_compiles > before_compiles);
        assert!(studio.live_swap_pending, "committed take was not live-refreshed");
        assert!(studio.recorder.is_none(), "canceled second take started");
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut audible = false;
        while Instant::now() < deadline {
            if telemetry.graph_swaps.load(Ordering::Acquire) > swaps_before {
                studio.seek_to_frame(seek_frame);
                std::thread::sleep(Duration::from_millis(5));
                if f32::from_bits(telemetry.current_peak_bits.load(Ordering::Relaxed)) > 0.0 {
                    audible = true;
                    break;
                }
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        assert!(
            audible,
            "first take was not audible after the live refresh: swaps {swaps_before}->{}, peak {}, callbacks {}, project_frame {}, playing {}",
            telemetry.graph_swaps.load(Ordering::Acquire),
            telemetry.current_peak_bits.load(Ordering::Relaxed),
            telemetry.callbacks.load(Ordering::Acquire),
            telemetry.project_frame.load(Ordering::Acquire),
            studio.playing
        );
        drop(gate);
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn deferred_audio_reconfiguration_reopens_or_stops_without_dead_playback() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        for case in ["buffer", "backend", "restart", "budget"] {
            let (mut studio, _dir, _source, held) =
                started_resident_source_studio(rate, &format!("deferred-reconfig-{case}"));
            let fanout = FakeFanoutGuard::enable();
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "{case}: {:?}", studio.error);
            let mut sink = take_fake_fanout_sink();
            let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
            let (_, _, bytes) = fixture_bytes(rate, 1, 128);
            let callback_ns = clock.elapsed_ns().saturating_add(1);
            CaptureSinkCore::write_at(&mut sink, &bytes, callback_ns);
            drop(sink);
            let before_compiles = studio.graph_compiles;
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some() {
                let started = Instant::now();
                studio.poll_recording_input();
                assert!(started.elapsed() < Duration::from_secs(5));
                assert!(Instant::now() < deadline, "{case}: finalization timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{case}: {:?}", studio.error);
            assert!(studio.publication_rebuild_job.is_some(), "{case}: publication job missing");
            assert!(studio.playing);
            let clips_before: usize =
                studio.project.tracks.iter().map(|track| track.clips.len()).sum();
            match case {
                "buffer" => studio.set_buffer_frames(256),
                "backend" => studio.set_backend(Backend::Jack),
                "restart" => studio.restart_audio(),
                "budget" => {
                    studio.set_buffer_frames(256);
                    studio.settings.media_budget_mb = 0;
                }
                _ => unreachable!(),
            }
            assert!(studio.playing, "{case}: playback state dropped");
            assert!(
                studio.driver.is_none() && studio.parked_driver.is_none(),
                "{case}: test did not clear both drivers"
            );
            drop(held);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some()
                || studio.publication_rebuild_needed
                || studio.deferred_publication_refresh.is_some()
                || studio.publication_refresh_pending.is_some()
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_secs(5),
                    "{case}: deferred restart poll blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    Instant::now() < deadline,
                    "{case}: deferred restart timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            if studio.playing {
                assert!(
                    studio.driver.is_some() || studio.parked_driver.is_some(),
                    "{case}: playing with no audio driver"
                );
                let driver = studio.current_audio_driver().unwrap();
                let callbacks = driver.telemetry().callbacks.load(Ordering::Acquire);
                let deadline = Instant::now() + Duration::from_secs(5);
                while driver.telemetry().callbacks.load(Ordering::Acquire) <= callbacks {
                    assert!(
                        Instant::now() < deadline,
                        "{case}: reopened driver stopped delivering callbacks"
                    );
                    std::thread::sleep(Duration::from_millis(2));
                }
                assert!(
                    studio.graph_compiles > before_compiles,
                    "{case}: deferred restart did not compile playback"
                );
                assert_eq!(studio.project.tracks[0].clips.len(), 1);
            } else {
                assert_eq!(case, "budget", "{case}: unexpected playback stop");
                let error = studio.error.clone().expect("preparation failure must be reported");
                assert!(error.contains("could not prepare the playback graph"), "{error}");
                assert!(error.contains("raise the media budget"), "{error}");
                assert!(studio.status.contains("playback stopped"), "{}", studio.status);
                assert!(studio.status.contains("could not be reopened"), "{}", studio.status);
                assert!(studio.driver.is_none() && studio.parked_driver.is_none());
                assert!(studio.publication_rebuild_job.is_none());
                assert!(!studio.publication_rebuild_needed);
                assert!(studio.deferred_publication_refresh.is_none());
                assert!(studio.publication_refresh_pending.is_none());
                let clips_after: usize =
                    studio.project.tracks.iter().map(|track| track.clips.len()).sum();
                assert_eq!(clips_after, clips_before, "published clips were lost");
                for _ in 0..20 {
                    let started = Instant::now();
                    studio.poll_publication_live_rebuild();
                    assert!(
                        started.elapsed() < Duration::from_millis(150),
                        "terminal failure poll blocked UI: {:?}",
                        started.elapsed()
                    );
                    assert!(!studio.playing);
                    assert!(studio.publication_rebuild_job.is_none());
                    assert!(!studio.publication_rebuild_needed);
                    assert!(studio.deferred_publication_refresh.is_none());
                    assert!(studio.publication_refresh_pending.is_none());
                    assert_eq!(studio.error.as_deref(), Some(error.as_str()));
                    std::thread::sleep(Duration::from_millis(1));
                }
                studio.settings.media_budget_mb = 512;
                studio.start_playback();
                assert!(studio.playing, "operator retry failed: {:?}", studio.error);
                assert!(studio.driver.is_some());
                let clips_retried: usize =
                    studio.project.tracks.iter().map(|track| track.clips.len()).sum();
                assert_eq!(clips_retried, clips_before);
            }
            drop(studio);
            drop(fanout);
        }
    }

    #[test]
    fn finalizer_spawn_failure_retires_delayed_backend_callback_off_ui() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) =
            two_armed_audio_studio(rate, "finalizer-delayed-backend");
        let path = next_take_path(1).unwrap();
        let preview = Arc::new(CapturePreview::new());
        let clock = Arc::new(CaptureClock {
            sample_rate: rate,
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        let stop = Arc::new(AtomicBool::new(false));
        let writer_gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let writer_done = Arc::new(AtomicBool::new(false));
        let writer = {
            let gate = Arc::clone(&writer_gate);
            let done = Arc::clone(&writer_done);
            std::thread::spawn(move || -> Result<FinalizedRecording, String> {
                let (lock, cvar) = &*gate;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = cvar.wait(released).unwrap();
                }
                done.store(true, Ordering::Release);
                Err("simulated delayed writer retired".into())
            })
        };
        let entered = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicBool::new(false));
        let callback_release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        studio.recorder = Some(ActiveRecording {
            input_stream: Some(PinnedCaptureStream::TestBackendCallback(DelayedBackendStream {
                entered: Arc::clone(&entered),
                dropped: Arc::clone(&dropped),
                release: Arc::clone(&callback_release),
            })),
            #[cfg(feature = "native-pipewire")]
            native: None,
            tap: None,
            timing: None,
            stop,
            worker: Some(writer),
            dropped: Arc::new(AtomicU64::new(0)),
            path,
            track_id: 1,
            start_frame: 0,
            arm_frame: 0,
            armed_ns: 0,
            clock,
            output_delay_frames: 0,
            calibration: None,
            preview,
            alignment: RecordingAlignment::default(),
            progress_frames: 0,
            progress_at: Instant::now(),
            passes: None,
        });
        let _spawn_failure = FinalizerSpawnFailureGuard::fail();
        let started = Instant::now();
        studio.toggle_recording();
        assert!(
            started.elapsed() < Duration::from_millis(150),
            "Stop blocked on finalizer spawn failure: {:?}",
            started.elapsed()
        );
        assert!(studio.recorder_is_finalizing());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !entered.load(Ordering::Acquire) {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "recovery poll blocked while backend callback delayed: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "teardown never entered delayed backend drop");
            std::thread::sleep(Duration::from_millis(2));
        }
        for _ in 0..3 {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "delayed backend callback blocked UI polling: {:?}",
                started.elapsed()
            );
            assert!(!dropped.load(Ordering::Acquire));
            let preview = Arc::clone(&studio.recorder.as_ref().unwrap().preview);
            let control = preview.control.lock().unwrap();
            let recovery = control
                .finalization
                .as_ref()
                .and_then(|channel| channel.recovery.as_ref())
                .expect("recovery owner retained");
            let slot = recovery.slot.lock().unwrap();
            let work = slot.as_ref().expect("finalizer work retained");
            assert!(
                !work.stop.load(Ordering::Acquire),
                "writers stopped before delayed backend callback retired"
            );
            drop(slot);
            drop(control);
            std::thread::sleep(Duration::from_millis(2));
        }
        {
            let (lock, cvar) = &*callback_release;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while !dropped.load(Ordering::Acquire) {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "delayed backend callback never dropped");
            std::thread::sleep(Duration::from_millis(1));
        }
        for _ in 0..3 {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "writer stop polling blocked UI: {:?}",
                started.elapsed()
            );
            assert!(studio.recorder_is_finalizing());
            assert!(!writer_done.load(Ordering::Acquire));
            std::thread::sleep(Duration::from_millis(2));
        }
        {
            let preview = Arc::clone(&studio.recorder.as_ref().unwrap().preview);
            let control = preview.control.lock().unwrap();
            let recovery = control
                .finalization
                .as_ref()
                .and_then(|channel| channel.recovery.as_ref())
                .expect("recovery owner retained");
            let slot = recovery.slot.lock().unwrap();
            let work = slot.as_ref().expect("finalizer work retained");
            assert!(
                work.stop.load(Ordering::Acquire),
                "writers were not stopped after callback retirement"
            );
        }
        {
            let (lock, cvar) = &*writer_gate;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "writer retirement blocked UI: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "delayed writer finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(writer_done.load(Ordering::Acquire));
        let error = studio.error.clone().expect("spawn failure must be reported");
        assert!(error.contains("finalizer thread could not start"), "{error}");
        assert!(error.contains("simulated delayed writer retired"), "{error}");
        assert!(studio.project.tracks.iter().all(|track| track.clips.is_empty()));
        assert_eq!(studio.history.undo_len(), 0);
    }

    #[test]
    fn finalizer_and_teardown_spawn_failures_keep_writers_alive_until_callback_retires() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "finalizer-double-spawn");
        let paths = [next_take_path(1).unwrap(), next_take_path(2).unwrap()];
        let clock = Arc::new(CaptureClock {
            sample_rate: rate,
            generation: next_capture_generation(),
            ..CaptureClock::default()
        });
        let (producer_one, consumer_one) = rtrb::RingBuffer::<StereoFrame>::new(8);
        let (producer_two, consumer_two) = rtrb::RingBuffer::<StereoFrame>::new(8);
        let (done, _done_rx) = std::sync::mpsc::sync_channel(1);
        let mut sink = CaptureFanoutSink {
            timed_next_frame: None,
            physical_channels: 2,
            lanes: vec![
                FanoutLane {
                    track_id: 1,
                    selected_channels: InputChannelMap::Mono(0).byte_offsets(),
                    producer: producer_one,
                    monitor: Arc::new(RecordingMonitor::new()),
                    peak: Arc::new(AtomicU32::new(0)),
                },
                FanoutLane {
                    track_id: 2,
                    selected_channels: InputChannelMap::Mono(1).byte_offsets(),
                    producer: producer_two,
                    monitor: Arc::new(RecordingMonitor::new()),
                    peak: Arc::new(AtomicU32::new(0)),
                },
            ],
            clock: Arc::clone(&clock),
            done,
        };
        let armed_ns = arm_capture(&clock);
        let stop = Arc::new(AtomicBool::new(false));
        let lane_frames: Arc<Mutex<[Vec<f32>; 2]>> =
            Arc::new(Mutex::new([Vec::new(), Vec::new()]));
        let spawn_lane_writer = |mut consumer: rtrb::Consumer<StereoFrame>,
                                 index: usize,
                                 lane_frames: Arc<Mutex<[Vec<f32>; 2]>>,
                                 stop: Arc<AtomicBool>| {
            std::thread::spawn(move || -> Result<FinalizedRecording, String> {
                let deadline = Instant::now() + Duration::from_secs(15);
                while !stop.load(Ordering::Acquire) {
                    if Instant::now() >= deadline {
                        return Err(format!("lane {} writer timed out", index + 1));
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                let mut frames = Vec::new();
                while let Ok(frame) = consumer.pop() {
                    frames.push(frame.left);
                }
                lane_frames.lock().unwrap()[index] = frames;
                Err(format!("lane {} writer retired", index + 1))
            })
        };
        let primary_writer = spawn_lane_writer(
            consumer_one,
            0,
            Arc::clone(&lane_frames),
            Arc::clone(&stop),
        );
        let secondary_writer = spawn_lane_writer(
            consumer_two,
            1,
            Arc::clone(&lane_frames),
            Arc::clone(&stop),
        );
        let preview = Arc::new(CapturePreview::new());
        preview.set_secondary(vec![SecondaryTake {
            path: paths[1].clone(),
            track_id: 2,
            worker: Some(secondary_writer),
            dropped: Arc::new(AtomicU64::new(0)),
            calibration: None,
            output_delay_frames: 0,
            arm_frame: 0,
        }]);
        let stream_entered = Arc::new(AtomicBool::new(false));
        let stream_dropped = Arc::new(AtomicBool::new(false));
        let stream_release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        studio.recorder = Some(ActiveRecording {
            input_stream: Some(PinnedCaptureStream::TestBackendCallback(DelayedBackendStream {
                entered: Arc::clone(&stream_entered),
                dropped: Arc::clone(&stream_dropped),
                release: Arc::clone(&stream_release),
            })),
            #[cfg(feature = "native-pipewire")]
            native: None,
            tap: None,
            timing: None,
            stop: Arc::clone(&stop),
            worker: Some(primary_writer),
            dropped: Arc::new(AtomicU64::new(0)),
            path: paths[0].clone(),
            track_id: 1,
            start_frame: 0,
            arm_frame: 0,
            armed_ns,
            clock: Arc::clone(&clock),
            output_delay_frames: 0,
            calibration: None,
            preview,
            alignment: RecordingAlignment::default(),
            progress_frames: 0,
            progress_at: Instant::now(),
            passes: None,
        });
        let callback_entered = Arc::new(AtomicBool::new(false));
        let callback_release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let callback_handle = {
            let callback_entered = Arc::clone(&callback_entered);
            let callback_release = Arc::clone(&callback_release);
            std::thread::spawn(move || {
                let mut held = false;
                TEST_CAPTURE_HOOK.with(|slot| {
                    *slot.borrow_mut() = Some(Box::new(move |point| {
                        if point == (CaptureHookPoint::LaneDelivered { frame: 0 }) && !held {
                            held = true;
                            callback_entered.store(true, Ordering::Release);
                            let (lock, cvar) = &*callback_release;
                            let mut released = lock.lock().unwrap();
                            while !*released {
                                released = cvar.wait(released).unwrap();
                            }
                        }
                    }));
                });
                let mut bytes = Vec::with_capacity(8);
                bytes.extend_from_slice(&0.25_f32.to_le_bytes());
                bytes.extend_from_slice(&(-0.5_f32).to_le_bytes());
                CaptureSinkCore::write_at(&mut sink, &bytes, armed_ns);
            })
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !callback_entered.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "callback never reached lane boundary");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(clock.committed_frames(), 1);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), u64::MAX);

        let _finalizer_failure = FinalizerSpawnFailureGuard::fail();
        let teardown_failure = TeardownSpawnFailureGuard::fail_persistently();
        let started = Instant::now();
        studio.toggle_recording();
        assert!(
            started.elapsed() < Duration::from_millis(150),
            "Stop blocked on double spawn failure: {:?}",
            started.elapsed()
        );
        assert!(studio.recorder_is_finalizing());
        assert_eq!(clock.end_frame.load(Ordering::Acquire), 1);
        assert!(!stop.load(Ordering::Acquire), "writers stopped with a live stream");
        assert!(!stream_entered.load(Ordering::Acquire));
        for _ in 0..3 {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "double spawn failure poll blocked UI: {:?}",
                started.elapsed()
            );
            assert!(studio.recorder_is_finalizing());
            assert!(!stop.load(Ordering::Acquire));
            assert!(!stream_entered.load(Ordering::Acquire));
            {
                let preview = Arc::clone(&studio.recorder.as_ref().unwrap().preview);
                let control = preview.control.lock().unwrap();
                let recovery = control
                    .finalization
                    .as_ref()
                    .and_then(|channel| channel.recovery.as_ref())
                    .expect("recovery owner retained");
                let slot = recovery.slot.lock().unwrap();
                let work = slot.as_ref().expect("finalizer work retained");
                assert!(work.stream.is_some(), "live stream ownership was lost");
                assert!(work.stream_teardown.is_none());
                assert!(!work.stop.load(Ordering::Acquire));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(lane_frames.lock().unwrap().iter().all(Vec::is_empty));

        // Retry succeeds: the teardown executor takes the stream and blocks in
        // its callback join while the fanout callback is still held.
        teardown_failure.allow_retry();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !stream_entered.load(Ordering::Acquire) {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "teardown retry poll blocked UI: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "teardown retry never started");
            std::thread::sleep(Duration::from_millis(1));
        }
        for _ in 0..3 {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "pending teardown poll blocked UI: {:?}",
                started.elapsed()
            );
            assert!(!stop.load(Ordering::Acquire), "writers stopped before callback retired");
            assert!(!stream_dropped.load(Ordering::Acquire));
        }
        {
            let (lock, cvar) = &*callback_release;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        callback_handle.join().unwrap();
        assert!(!stop.load(Ordering::Acquire));
        assert!(!stream_dropped.load(Ordering::Acquire));
        assert!(lane_frames.lock().unwrap().iter().all(Vec::is_empty));
        for _ in 0..3 {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "held stream teardown blocked UI: {:?}",
                started.elapsed()
            );
            assert!(!stop.load(Ordering::Acquire));
            assert!(!stream_dropped.load(Ordering::Acquire));
        }
        {
            let (lock, cvar) = &*stream_release;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "recovered writer drain blocked UI: {:?}",
                started.elapsed()
            );
            assert!(Instant::now() < deadline, "double spawn recovery timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(stream_dropped.load(Ordering::Acquire));
        let recovered = lane_frames.lock().unwrap();
        assert_eq!(recovered[0], vec![0.25_f32]);
        assert_eq!(recovered[1], vec![-0.5_f32]);
        assert_eq!(recovered[0].len(), recovered[1].len());
        assert_eq!(clock.committed_frames(), 1);
        assert_eq!(clock.end_frame.load(Ordering::Acquire), 1);
        let error = studio.error.clone().expect("double spawn failure must be reported");
        assert!(error.contains("finalizer thread could not start"), "{error}");
        assert!(error.contains("lane 1 writer retired"), "{error}");
        assert!(error.contains("lane 2 writer retired"), "{error}");
        assert!(studio.project.tracks.iter().all(|track| track.clips.is_empty()));
        assert_eq!(studio.history.undo_len(), 0);
    }

    #[test]
    fn cancellation_handlers_defer_during_initial_finalization_with_cache_lock() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        for case in ["stop", "pause", "return-playing"] {
            let (mut studio, _dir, _devices, source, held) =
                resident_publication_studio(rate, &format!("initial-finalizing-{case}"));
            let fanout = FakeFanoutGuard::enable().enable_transport();
            studio.playing = true;
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "{case}: {:?}", studio.error);
            let path = studio.recorder.as_ref().unwrap().path.clone();
            let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
            let mut sink = take_fake_fanout_sink();
            let (_, _, bytes) = fixture_bytes(rate, 1, 128);
            let callback_ns = clock.elapsed_ns().saturating_add(1);
            CaptureSinkCore::write_at(&mut sink, &bytes, callback_ns);
            drop(sink);
            let (gate, _state) = PublicationGateGuard::new(&path);
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            studio.toggle_recording();
            assert!(
                studio.recorder.as_ref().unwrap().preview.has_queued(),
                "{case}: queued intent missing"
            );
            let _midi = ForceMidiConnectionGuard::enable();
            let before_compiles = studio.graph_compiles;
            let started = Instant::now();
            match case {
                "stop" => studio.stop_playback(),
                "pause" => studio.pause_playback(),
                "return-playing" => {
                    assert_eq!(studio.return_to_start_action(), Some("refresh"));
                    studio.menu_action(Some("refresh"));
                }
                _ => unreachable!(),
            }
            let elapsed = started.elapsed();
            assert!(
                elapsed < Duration::from_millis(150),
                "{case}: initial-finalization handler blocked on media preparation: {elapsed:?}"
            );
            assert_eq!(
                studio.graph_compiles, before_compiles,
                "{case}: handler compiled synchronously during finalization"
            );
            assert!(studio.recorder_is_finalizing());
            assert!(
                studio.deferred_publication_refresh.is_some(),
                "{case}: deferred refresh request was lost"
            );
            assert!(
                !studio.recorder.as_ref().unwrap().preview.has_queued(),
                "{case}: queued intent was not canceled"
            );
            for _ in 0..2 {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(150),
                    "{case}: poll blocked during initial finalization"
                );
                assert_eq!(studio.graph_compiles, before_compiles);
                assert!(studio.deferred_publication_refresh.is_some());
                assert!(studio.recorder_is_finalizing());
            }
            gate.release();
            drop(held);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some()
                || studio.publication_rebuild_job.is_some()
                || studio.deferred_publication_refresh.is_some()
                || studio.publication_rebuild_needed
                || studio.publication_refresh_pending.is_some()
            {
                let started = Instant::now();
                studio.poll_recording_input();
                assert!(
                    started.elapsed() < Duration::from_secs(5),
                    "{case}: deferred completion blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    Instant::now() < deadline,
                    "{case}: deferred completion timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{case}: {:?}", studio.error);
            assert!(
                studio.graph_compiles > before_compiles,
                "{case}: deferred graph refresh never ran"
            );
            assert!(studio.driver.is_some(), "{case}: driver missing after deferred refresh");
            assert!(
                matches!(studio.media[&source].asset.as_ref(), AudioAsset::Streamed(_)),
                "{case}: prepared media was not applied"
            );
            assert!(studio.recorder.is_none(), "{case}: queued take started");
            for track in &studio.project.tracks {
                assert_eq!(track.clips.len(), 1, "{case}: unexpected take clip");
            }
            if case == "return-playing" {
                assert!(studio.playing);
                assert_eq!(studio.playhead_frame, 0);
            }
            drop(studio);
            drop(fanout);
        }
    }

    #[test]
    fn playing_return_keeps_frame_zero_destination_across_deferred_publication() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, _dir, _source, held) =
            started_resident_source_studio(rate, "playing-return-destination");
        let fanout = FakeFanoutGuard::enable();
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        let mut sink = take_fake_fanout_sink();
        let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
        let (_, _, bytes) = fixture_bytes(rate, 1, 128);
        let callback_ns = clock.elapsed_ns().saturating_add(1);
        CaptureSinkCore::write_at(&mut sink, &bytes, callback_ns);
        drop(sink);
        studio.toggle_recording();
        assert!(studio.recorder_is_finalizing());
        studio.toggle_recording();
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            let started = Instant::now();
            studio.poll_recording_input();
            assert!(started.elapsed() < Duration::from_secs(5));
            assert!(Instant::now() < deadline, "return finalization timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.pending_queued_resume.is_some());
        assert!(studio.publication_rebuild_job.is_some());
        let ctx = eg_test_context();
        let mut frame = eframe::Frame::_new_kittest();
        std::thread::sleep(Duration::from_millis(20));
        full_ui_step(&ctx, &mut studio, &mut frame);
        assert!(studio.playhead_frame > 0);
        let before_compiles = studio.graph_compiles;
        assert_eq!(studio.return_to_start_action(), Some("refresh"));
        studio.menu_action(Some("refresh"));
        assert!(studio.pending_queued_resume.is_none());
        assert_eq!(studio.playhead_frame, 0);
        assert!(studio.explicit_restart_destination.is_some());
        for _ in 0..5 {
            std::thread::sleep(Duration::from_millis(10));
            full_ui_step(&ctx, &mut studio, &mut frame);
        }
        assert!(
            studio.playhead_frame > 0,
            "advancing telemetry did not overwrite the deferred cursor"
        );
        assert!(studio.publication_rebuild_job.is_some());
        assert!(matches!(
            studio.deferred_publication_refresh,
            Some(DeferredPublicationRefresh::FullRestart)
        ));
        drop(held);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some()
            || studio.publication_rebuild_needed
            || studio.deferred_publication_refresh.is_some()
            || studio.publication_refresh_pending.is_some()
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "return publication poll blocked UI: {:?}",
                started.elapsed()
            );
            assert!(
                Instant::now() < deadline,
                "return publication timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.playing);
        assert_eq!(studio.playhead_frame, 0, "deferred restart lost frame-zero destination");
        assert_eq!(studio.pending_arrangement_seek, Some(0));
        assert!(studio.driver.is_some());
        assert!(studio.graph_compiles > before_compiles);
        assert!(studio.recorder.is_none());
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn deferred_monitor_prepares_session_media_for_current_view() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        // Switch views while the monitor worker itself is running.
        {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, "monitor-session-view-switch");
            studio.project.tracks[1].armed = false;
            let gate_source =
                add_silent_streamed_test_clip(&mut studio, &dir.dir, rate, "view-gate.wav", 80_000);
            let (cached, uncached) = add_session_test_media(&mut studio, &dir.dir, rate);
            studio.settings.media_budget_mb = 512;
            install_private_alsa_driver(&mut studio);
            studio.view = View::Arrangement;
            studio.playback_view = View::Arrangement;
            let before_compiles = studio.graph_compiles;
            let gate = PrepGateGuard::media(&gate_source, 1);
            assert!(studio.schedule_publication_monitor_refresh_preserving(None, None));
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                studio.poll_publication_live_rebuild();
                assert!(Instant::now() < deadline, "monitor worker never blocked");
                std::thread::sleep(Duration::from_millis(1));
            }
            studio.change_view(View::Session);
            assert!(studio.view == View::Session);
            drop(gate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some()
                || studio.deferred_publication_refresh.is_some()
                || studio.publication_rebuild_needed
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_secs(5),
                    "session monitor poll blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    Instant::now() < deadline,
                    "session monitor reprepare timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{:?}", studio.error);
            assert!(studio.view == View::Session);
            assert!(studio.graph_compiles > before_compiles);
            assert!(studio.driver.is_some());
            assert!(studio.media.contains_key(&uncached), "uncached session source was not loaded");
            assert!(studio.media.contains_key(&cached));
            assert!(matches!(
                studio.media[&cached].asset.as_ref(),
                AudioAsset::Streamed(_)
            ));
            assert!(studio.prepared_live_media_override.is_none());
            drop(studio);
        }
        // Cancel a delayed queued recording with a MIDI monitor refresh
        // requested, switch to Session, then release the worker.
        {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, "monitor-session-queued-cancel");
                let gate_source =
                add_silent_streamed_test_clip(&mut studio, &dir.dir, rate, "cancel-gate.wav", 80_000);
            let (cached, uncached) = add_session_test_media(&mut studio, &dir.dir, rate);
            studio.settings.media_budget_mb = 512;
            install_private_alsa_driver(&mut studio);
            let fanout = FakeFanoutGuard::enable();
            studio.playing = true;
            studio.playback_view = View::Arrangement;
            let gate = PrepGateGuard::media(&gate_source, 2);
            studio.toggle_recording();
            assert!(studio.recorder.is_some(), "{:?}", studio.error);
            let mut sink = take_fake_fanout_sink();
            let clock = Arc::clone(&studio.recorder.as_ref().unwrap().clock);
            let (_, _, bytes) = fixture_bytes(rate, 1, 128);
            let callback_ns = clock.elapsed_ns().saturating_add(1);
            CaptureSinkCore::write_at(&mut sink, &bytes, callback_ns);
            drop(sink);
            studio.toggle_recording();
            assert!(studio.recorder_is_finalizing());
            studio.toggle_recording();
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.recorder.is_some() {
                studio.poll_recording_input();
                assert!(Instant::now() < deadline, "session queued finalization timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{:?}", studio.error);
            assert!(studio.pending_queued_resume.is_some());
            let deadline = Instant::now() + Duration::from_secs(10);
            while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
                studio.poll_publication_live_rebuild();
                assert!(Instant::now() < deadline, "queued worker never blocked");
                std::thread::sleep(Duration::from_millis(1));
            }
            let _midi = ForceMidiConnectionGuard::enable();
            let before_compiles = studio.graph_compiles;
            studio.stop_playback();
            assert!(studio.pending_queued_resume.is_none());
            assert!(matches!(
                studio.deferred_publication_refresh,
                Some(DeferredPublicationRefresh::Monitor)
            ));
            studio.change_view(View::Session);
            assert!(studio.view == View::Session);
            drop(gate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while studio.publication_rebuild_job.is_some()
                || studio.deferred_publication_refresh.is_some()
                || studio.publication_rebuild_needed
            {
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_secs(5),
                    "session monitor cancel poll blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    Instant::now() < deadline,
                    "session monitor cancel timed out: {:?} {}",
                    studio.error,
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.error.is_none(), "{:?}", studio.error);
            assert!(studio.recorder.is_none(), "canceled take started");
            assert_eq!(studio.project.tracks[0].clips.len(), 1);
            assert!(studio.graph_compiles > before_compiles);
            assert!(studio.driver.is_some());
            assert!(studio.view == View::Session);
            assert!(studio.media.contains_key(&uncached));
            assert!(studio.media.contains_key(&cached));
            assert!(studio.prepared_live_media_override.is_none());
            drop(studio);
            drop(fanout);
        }
    }

    fn blocked_prepared_live_media_work(
        dir: &Path,
        source: &Path,
        rate: u32,
    ) -> (
        daw_engine::media::test_gates::ReadAheadGateGuard,
        PreparedLiveMediaWork,
    ) {
        write_test_stereo_wav(source, rate, 160_000);
        let gate = daw_engine::media::test_gates::arm_read_ahead_gate();
        let mut loader = MediaLoader::new(dir.join("retire-work-cache"), true)
            .with_resident_threshold(0);
        let asset_arc = loader.load(source, rate).unwrap();
        let AudioAsset::Streamed(asset) = asset_arc.as_ref() else {
            panic!("expected streamed asset");
        };
        let transport = Arc::new(daw_engine::media::MediaTransport::new(rate));
        let placement = daw_engine::LaneClipPlacement {
            start_frame: 0,
            end_frame: 96_000,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            crossfade_frames: 0,
            crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
            play: daw_engine::ClipPlayback::NORMAL,
        };
        let clip =
            daw_engine::StreamedLaneClip::new(placement, asset, &transport, 0, None).unwrap();
        let mut prepared = PreparedLiveMedia::default();
        prepared.arrangement.insert(90, clip);
        assert!(
            gate.wait_entered(Duration::from_secs(10)),
            "read-ahead gate was never entered"
        );
        (
            gate,
            PreparedLiveMediaWork {
                loader,
                prepared,
                replacements: HashMap::new(),
                loaded_media: Vec::new(),
                created_transport: Some((rate, transport)),
                clear_other_rate: false,
            },
        )
    }

    fn dummy_publication_job(
        receiver: std::sync::mpsc::Receiver<Result<PreparedLiveMediaWork, String>>,
    ) -> PublicationRebuildJob {
        let project = Project::new("retirement", Tempo::from_bpm(120.0).unwrap());
        let budget = MediaOwnershipBudget::new(1);
        let ownership = budget.try_acquire().expect("test ownership permit");
        PublicationRebuildJob {
            receiver,
            expected_project: project.clone(),
            expected_media: Vec::new(),
            expected_transport: None,
            expected_sample_rate: 48_000,
            expected_budget_mb: 512,
            expected_streaming: true,
            expected_playback_view: View::Arrangement,
            expected_view: View::Arrangement,
            expected_playhead: 0,
            expected_destination: None,
            expected_restart_origin: None,
            expected_playback_instance: None,
            expected_transport_revision: None,
            expected_external_clock_revision: None,
            expected_tempo_map: project.tempo_map,
            tempo_map_is_playback: false,
            expected_tempo_revision: None,
            expected_queued_origin: None,
            purpose: PublicationRebuildPurpose::LiveRefresh,
            warning: None,
            preserve_error: None,
            preserve_status: None,
            ownership,
        }
    }

    #[test]
    fn retirement_admission_bounds_superseded_preparations_and_failed_spawns() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, "retire-bound");
            add_streamed_test_clip(
                &mut studio,
                &dir.dir,
                rate,
                "retire-bound.wav",
                160_000,
                0,
                8 * PPQ,
                None,
            );
            studio.settings.media_budget_mb = 512;
            let blocker = dir.dir.join("retire-blocker.wav");
            let (gate, work) = blocked_prepared_live_media_work(&dir.dir, &blocker, rate);
            let permit = studio
                .media_ownership
                .try_acquire()
                .expect("blocked retirement permit");
            studio.defer_retirement_job(Box::new(move || {
                let _permit = permit;
                drop(work);
            }));
            let deadline = Instant::now() + Duration::from_secs(5);
            while !retirement_running() {
                assert!(Instant::now() < deadline, "retirement worker never started");
                std::thread::sleep(Duration::from_millis(1));
            }
            for _ in 0..12 {
                let started = Instant::now();
                let outcome = studio.spawn_publication_rebuild(
                    false,
                    studio.project.tempo_map.clone(),
                    false,
                    PublicationRebuildPurpose::FullRestart,
                    None,
                    None,
                    None,
                );
                assert!(
                    matches!(
                        outcome,
                        PublicationSpawnOutcome::Prepared | PublicationSpawnOutcome::Deferred
                    ),
                    "unexpected spawn outcome: {outcome:?}"
                );
                assert!(
                    started.elapsed() < Duration::from_millis(150),
                    "saturated supersede blocked UI: {:?}",
                    started.elapsed()
                );
                let started = Instant::now();
                studio.poll_publication_live_rebuild();
                assert!(
                    started.elapsed() < Duration::from_millis(150),
                    "saturated publication poll blocked UI: {:?}",
                    started.elapsed()
                );
                assert!(
                    studio.media_ownership.outstanding() <= STUDIO_MEDIA_OWNERSHIP_LIMIT,
                    "retained Studio ownership exceeded bound: {}",
                    studio.media_ownership.outstanding()
                );
                assert!(
                    outstanding_retirement_count() <= MAX_RETIREMENT_JOBS,
                    "global retirement queue exceeded bound"
                );
                assert!(studio.deferred_retirements.len() <= STUDIO_MEDIA_OWNERSHIP_LIMIT);
            }
            let started = Instant::now();
            drop(studio);
            assert!(
                started.elapsed() < Duration::from_millis(150),
                "UI destruction blocked on retired ownership: {:?}",
                started.elapsed()
            );
            gate.release();
            drop(gate);
            let deadline = Instant::now() + Duration::from_secs(10);
            while outstanding_retirement_count() > 0 {
                assert!(Instant::now() < deadline, "retirement queue did not drain");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(pending_retirement_count(), 0);
        }
        // Persistent executor-creation failure retains bounded pending jobs and
        // drains completely after the failure clears.
        {
            let (mut studio, _dir, _devices) =
                two_armed_audio_studio(rate, "retire-spawn-fail");
            let _hold = HoldRetirementFlushGuard::enable();
            let failure = RetirementSpawnFailureGuard::fail(u32::MAX);
            let mut markers = Vec::new();
            for _ in 0..16 {
                let Some(permit) = studio.media_ownership.try_acquire() else {
                    break;
                };
                let marker = Arc::new(AtomicBool::new(false));
                markers.push(Arc::clone(&marker));
                studio.defer_retirement_job(Box::new(move || {
                    let _permit = permit;
                    marker.store(true, Ordering::Release);
                }));
            }
            assert_eq!(markers.len(), STUDIO_MEDIA_OWNERSHIP_LIMIT);
            assert_eq!(
                studio.media_ownership.outstanding(),
                STUDIO_MEDIA_OWNERSHIP_LIMIT
            );
            assert!(studio.deferred_retirements.is_empty());
            assert!(pending_retirement_count() >= markers.len());
            assert!(outstanding_retirement_count() <= MAX_RETIREMENT_JOBS);
            drop(failure);
            drop(_hold);
            flush_pending_media_retirements();
            let deadline = Instant::now() + Duration::from_secs(10);
            while markers.iter().any(|marker| !marker.load(Ordering::Acquire))
                || studio.media_ownership.outstanding() > 0
                || outstanding_retirement_count() > 0
            {
                assert!(
                    Instant::now() < deadline,
                    "failed-spawn pending retirements did not drain"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(studio.media_ownership.outstanding(), 0);
            drop(studio);
        }
    }

    #[test]
    fn retirement_executor_owns_receiver_and_preserves_failed_dispatch() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (_studio, dir, _devices) = two_armed_audio_studio(rate, "retire-ownership");
        // A buffered result holding the last transport owner and a blocked
        // reader must be destroyed by the retirement executor, never the UI.
        let source_one = dir.dir.join("retire-buffered.wav");
        let (gate_one, work_one) =
            blocked_prepared_live_media_work(&dir.dir, &source_one, rate);
        let (sender_one, receiver_one) = std::sync::mpsc::channel();
        sender_one.send(Ok(work_one)).unwrap();
        let job_one = dummy_publication_job(receiver_one);
        let started = Instant::now();
        assert!(retire_publication_job(job_one).is_ok());
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(150),
            "buffered result retirement blocked UI: {elapsed:?}"
        );
        gate_one.release();
        drop(gate_one);
        let marker_one = Arc::new(AtomicBool::new(false));
        let marker = Arc::clone(&marker_one);
        assert!(retire_off_ui(move || marker.store(true, Ordering::Release)).is_ok());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !marker_one.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "executor did not retire buffered result");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(pending_retirement_count(), 0);

        // A worker that sends its owning result after retirement must also
        // never block or destroy that result on the UI thread.
        let source_two = dir.dir.join("retire-interleaved.wav");
        let (gate_two, work_two) =
            blocked_prepared_live_media_work(&dir.dir, &source_two, rate);
        let (sender_two, receiver_two) = std::sync::mpsc::channel();
        let (go_sender, go_receiver) = std::sync::mpsc::channel::<()>();
        let sender_thread = std::thread::spawn(move || {
            let _ = go_receiver.recv();
            let _ = sender_two.send(Ok(work_two));
        });
        let job_two = dummy_publication_job(receiver_two);
        let started = Instant::now();
        assert!(retire_publication_job(job_two).is_ok());
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(150),
            "interleaved retirement blocked UI: {elapsed:?}"
        );
        go_sender.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        gate_two.release();
        drop(gate_two);
        sender_thread.join().unwrap();
        let marker_two = Arc::new(AtomicBool::new(false));
        let marker = Arc::clone(&marker_two);
        assert!(retire_off_ui(move || marker.store(true, Ordering::Release)).is_ok());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !marker_two.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "executor did not retire interleaved result");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(pending_retirement_count(), 0);

        // Dispatch/spawn failure must retain the job in the pending queue and
        // later flush it to the executor instead of dropping it on the UI.
        let source_three = dir.dir.join("retire-failed-dispatch.wav");
        let (gate_three, work_three) =
            blocked_prepared_live_media_work(&dir.dir, &source_three, rate);
        let (sender_three, receiver_three) = std::sync::mpsc::channel();
        sender_three.send(Ok(work_three)).unwrap();
        let job_three = dummy_publication_job(receiver_three);
        let _hold = HoldRetirementFlushGuard::enable();
        let failure = RetirementSpawnFailureGuard::fail(1);
        let started = Instant::now();
        assert!(retire_publication_job(job_three).is_ok());
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(150),
            "failed dispatch retirement blocked UI: {elapsed:?}"
        );
        assert_eq!(
            pending_retirement_count(),
            1,
            "failed dispatch dropped retirement ownership"
        );
        drop(failure);
        drop(_hold);
        flush_pending_media_retirements();
        assert_eq!(pending_retirement_count(), 0);
        let marker_three = Arc::new(AtomicBool::new(false));
        let marker = Arc::clone(&marker_three);
        assert!(retire_off_ui(move || marker.store(true, Ordering::Release)).is_ok());
        std::thread::sleep(Duration::from_millis(20));
        gate_three.release();
        drop(gate_three);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !marker_three.load(Ordering::Acquire) {
            assert!(
                Instant::now() < deadline,
                "executor did not retire failed-dispatch job after flush"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn rejected_canceled_and_superseded_prepared_media_retire_read_ahead_off_ui() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        for case in ["rejected", "canceled", "superseded"] {
            let (mut studio, dir, _devices) =
                two_armed_audio_studio(rate, &format!("retire-media-{case}"));
            let source = dir.dir.join("resident-retire.wav");
            write_test_stereo_wav(&source, rate, 160_000);
            let cache = dir.dir.join("retire-cache");
            studio.media_loader = MediaLoader::new(cache, true);
            studio.decode_cached(&source).unwrap();
            assert!(matches!(studio.media[&source].asset.as_ref(), AudioAsset::Resident(_)));
            let mut media_track = Track::new(30, "Resident", TrackKind::Audio);
            media_track.clips.push(Clip {
                id: 90,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(8 * PPQ),
                kind: ClipKind::Audio(AudioClip::new(source.clone())),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            });
            studio.project.tracks.push(media_track);
            studio.history = ProjectHistory::new(&studio.project);
            studio.settings.media_budget_mb = 512;
            install_private_alsa_driver(&mut studio);
            studio.start_playback();
            assert!(studio.playing, "{case}: {:?}", studio.error);
            studio.settings.media_budget_mb = 1;
            assert!(studio.media_transport.is_none());
            let gate = daw_engine::media::test_gates::arm_read_ahead_gate();
            studio.schedule_publication_live_rebuild(None);
            assert!(studio.publication_rebuild_job.is_some());
            assert!(
                gate.wait_entered(Duration::from_secs(10)),
                "{case}: read-ahead thread never reached gate"
            );
            std::thread::sleep(Duration::from_millis(50));
            let started = Instant::now();
            match case {
                "rejected" => {
                    studio.playing = false;
                    let deadline = Instant::now() + Duration::from_secs(10);
                    loop {
                        let started = Instant::now();
                        studio.poll_publication_live_rebuild();
                        let elapsed = started.elapsed();
                        assert!(
                            elapsed < Duration::from_millis(150),
                            "{case}: discarding prepared media blocked UI: {elapsed:?}"
                        );
                        if studio.publication_rebuild_job.is_none() {
                            break;
                        }
                        assert!(Instant::now() < deadline, "{case}: prepared result never arrived");
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                "canceled" => {
                    let job = studio.publication_rebuild_job.take().expect("job exists");
                    studio.defer_retirement_job(publication_retirement_job(job));
                }
                "superseded" => {
                    let tempo_map = studio.project.tempo_map.clone();
                    assert!(studio
                        .spawn_publication_rebuild(
                            false,
                            tempo_map,
                            false,
                            PublicationRebuildPurpose::FullRestart,
                            None,
                            None,
                            None,
                        )
                        .is_prepared());
                    if let Some(job) = studio.publication_rebuild_job.take() {
                        studio.defer_retirement_job(publication_retirement_job(job));
                    }
                }
                _ => unreachable!(),
            }
            if case != "rejected" {
                let elapsed = started.elapsed();
                assert!(
                    elapsed < Duration::from_millis(150),
                    "{case}: retirement blocked UI: {elapsed:?}"
                );
            }
            assert!(studio.media_transport.is_none(), "{case}: rejected transport was installed");
            assert!(matches!(
                studio.media[&source].asset.as_ref(),
                AudioAsset::Resident(_)
            ));
            gate.release();
            drop(studio);
        }
    }

    #[test]
    fn handover_state_blocks_recording_and_unacked_stop_recovers() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) =
            two_armed_audio_studio(rate, "handover-recording-guard");
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
        studio.pending_driver_handover = Some(PendingDriverHandover {
            ticket: u32::MAX,
            telemetry,
            playback_instance: studio.playback_instance,
            transport_revision: studio.transport_context_revision,
            sample_rate: rate,
            source_tempo_map: studio.project.tempo_map.clone(),
            started_at: Instant::now(),
            warning: None,
            preserve_error: None,
            preserve_status: None,
        });
        assert!(studio.playback_output_missing_for_recording());
        let before_project = studio.project.clone();
        studio.toggle_recording();
        assert!(studio.recorder.is_none(), "record started during handover stop");
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("waiting for audio output handover before recording")),
            "{:?}",
            studio.error
        );
        assert_eq!(studio.project, before_project);
        studio.project.tracks[1].armed = false;
        studio.error = None;
        studio.toggle_recording();
        assert!(studio.recorder.is_none(), "single-track record started during handover");
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("waiting for audio output handover before recording")),
            "{:?}",
            studio.error
        );
        let mut midi = Track::new(50, "Keys", TrackKind::Midi);
        midi.armed = true;
        studio.project.tracks.push(midi);
        studio.project.tracks[0].armed = false;
        studio.error = None;
        studio.start_midi_take(50);
        assert!(studio.midi_take.is_none(), "MIDI record started during handover");
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("waiting for audio output handover before recording")),
            "{:?}",
            studio.error
        );
        // Session performance recording uses a separate entry point.
        studio.view = View::Session;
        studio.playback_view = View::Session;
        studio.session_performance = None;
        studio.error = None;
        studio.toggle_recording();
        assert!(
            studio.session_performance.is_none(),
            "Session performance record started during handover"
        );
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("waiting for audio output handover before recording")),
            "{:?}",
            studio.error
        );
        studio.view = View::Arrangement;
        studio.playback_view = View::Arrangement;
        studio.project = before_project;
        studio.history = ProjectHistory::new(&studio.project);
        studio.pending_driver_handover = None;
        let fanout = FakeFanoutGuard::enable();
        studio.error = None;
        studio.toggle_recording();
        assert!(studio.recorder.is_some(), "{:?}", studio.error);
        studio.stop_playback();
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.recorder.is_some() {
            studio.poll_recording_input();
            assert!(Instant::now() < deadline, "take cleanup timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(studio);
        drop(fanout);

        // An unacknowledged handover stop has a bounded terminal outcome
        // instead of polling forever while callbacks continue.
        let (mut studio, _dir, _devices) =
            two_armed_audio_studio(rate, "handover-ack-timeout");
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
        let _timeout = HandoverAckTimeoutGuard::enable(50);
        studio.pending_driver_handover = Some(PendingDriverHandover {
            ticket: u32::MAX,
            telemetry,
            playback_instance: studio.playback_instance,
            transport_revision: studio.transport_context_revision,
            sample_rate: rate,
            source_tempo_map: studio.project.tempo_map.clone(),
            started_at: Instant::now(),
            warning: None,
            preserve_error: None,
            preserve_status: None,
        });
        std::thread::sleep(Duration::from_millis(60));
        studio.poll_publication_live_rebuild();
        assert!(!studio.playing, "unacked handover kept logical playback alive");
        assert!(studio.driver.is_none() && studio.parked_driver.is_none());
        assert!(studio.pending_driver_handover.is_none());
        let error = studio.error.clone().expect("timeout must be reported");
        assert!(error.contains("did not acknowledge the handover stop"), "{error}");
        drop(studio);
    }

    #[test]
    fn restart_origin_binds_its_source_clock_and_converts_once() {
        use daw_core::time::{Tempo, TempoMap};
        let map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let origin = RestartOrigin::new(96_000, 48_000, &map);
        assert_eq!(origin.resolve(&map, 48_000), 96_000, "identity stays exact");
        assert_eq!(origin.resolve(&map, 96_000), 192_000, "upward rate doubles frames");
        let downward = RestartOrigin::new(192_000, 96_000, &map);
        assert_eq!(downward.resolve(&map, 48_000), 96_000, "downward rate halves frames");
        assert_eq!(
            RestartOrigin::new(96_012, 48_000, &map).resolve(&map, 96_000),
            192_024,
            "rate-only conversion scales elapsed time instead of quantizing to ticks"
        );
        assert_eq!(
            RestartOrigin::new(96_013, 48_000, &map).resolve(&map, 48_000),
            96_013,
            "same-rate identity keeps the exact frame"
        );
        let mut slower = map.clone();
        let _ = slower.insert(MusicalTime::ZERO, Tempo::from_bpm(60.0).unwrap());
        assert_eq!(
            origin.resolve(&slower, 48_000),
            192_000,
            "the same musical position takes twice as long at half tempo"
        );
        assert_eq!(origin.resolve(&slower, 96_000), 384_000);

        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "restart-origin-rate");
        studio.backend = Backend::Alsa;
        studio.settings.preferred_sample_rate = None;
        let bound = RestartOrigin::new(96_000, rate, &studio.project.tempo_map);
        studio.switch_sample_rate(96_000);
        assert_eq!(studio.sample_rate, 96_000);
        assert_eq!(
            bound.resolve(&studio.project.tempo_map, studio.sample_rate),
            192_000,
            "bound origin must convert from its 48 kHz source clock"
        );
        let outcome = studio.spawn_publication_rebuild_inner(
            false,
            studio.project.tempo_map.clone(),
            false,
            PublicationRebuildPurpose::FullRestart,
            None,
            None,
            None,
            Some(bound),
        );
        assert!(outcome.is_prepared(), "{outcome:?}");
        let job = studio.publication_rebuild_job.as_ref().expect("restart job");
        assert_eq!(
            job.expected_playhead, 192_000,
            "rate-changing restart kept the old raw frame"
        );
        assert_eq!(
            job.expected_restart_origin
                .as_ref()
                .map(|origin| origin.resolve(&studio.project.tempo_map, studio.sample_rate)),
            Some(192_000)
        );
        assert_eq!(studio.playhead_frame, 192_000);
        drop(studio);
    }

    #[test]
    fn aborted_opening_rate_rebases_bound_restart_origin() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 96_000_u32;
        let actual_rate = 48_000_u32;
        let (mut studio, _dir, _devices) =
            two_armed_audio_studio(actual_rate, "opening-abort-origin");
        studio.backend = Backend::Alsa;
        studio.settings.preferred_sample_rate = None;
        studio.switch_sample_rate(rate);
        studio.playing = true;
        let origin = RestartOrigin::new(192_000, rate, &studio.project.tempo_map);
        let expected_at_48k = origin.resolve(&studio.project.tempo_map, actual_rate);
        assert_eq!(expected_at_48k, 96_000);
        // The driver really opens at 48 kHz although 96 kHz was requested:
        // exercise the post-acquisition abort, not the early preference check.
        let _forced = ForcedDriverRateGuard::enable(actual_rate);
        let applied = studio.apply_full_restart_with_rate(rate, Some(origin));
        assert!(!applied, "96 kHz opening must abort against the 48 kHz stream");
        assert_eq!(studio.sample_rate, actual_rate);
        assert_eq!(
            studio.playhead_frame, expected_at_48k,
            "aborted opening kept the 96 kHz frame as 48 kHz coordinates"
        );
        assert_eq!(
            studio.deferred_publication_refresh,
            Some(DeferredPublicationRefresh::FullRestart)
        );
        studio.stop_playback();
        drop(studio);
    }

    #[test]
    fn blocked_restart_rebases_origin_when_saved_tempo_map_changes() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "restart-map-rebase");
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "restart-map.wav",
            160_000,
            0,
            8 * PPQ,
            None,
        );
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.playhead_frame = 48_000;
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
        let deadline = Instant::now() + Duration::from_secs(5);
        while telemetry
            .arrangement_seek_revision
            .load(Ordering::Acquire)
            != studio.arrangement_seek_revision
            || telemetry.callbacks.load(Ordering::Acquire) == 0
        {
            assert!(Instant::now() < deadline, "initial playback did not start");
            std::thread::sleep(Duration::from_millis(1));
        }
        let gate = PrepGateGuard::media(&source, 1);
        assert!(studio.schedule_publication_full_restart(None, None, None));
        wait_for_publication_job(&mut studio, PublicationRebuildPurpose::FullRestart);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            studio.poll_publication_live_rebuild();
            assert!(Instant::now() < deadline, "restart worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        let origin = studio
            .publication_rebuild_job
            .as_ref()
            .expect("blocked restart")
            .expected_restart_origin
            .clone()
            .expect("bound restart origin");
        let mut slower = studio.project.tempo_map.clone();
        let _ = slower.insert(MusicalTime::ZERO, Tempo::from_bpm(60.0).unwrap());
        studio.project.tempo_map = slower.clone();
        let expected = origin.resolve(&slower, studio.sample_rate);
        assert!(
            expected > origin.frame,
            "half tempo must move the same musical position later"
        );
        drop(gate);
        let gate = PrepGateGuard::media(&source, 1);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            studio.poll_publication_live_rebuild();
            if studio
                .publication_rebuild_job
                .as_ref()
                .is_some_and(|job| job.expected_playhead == expected)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "retry did not rebase the origin to the new tempo map: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(studio.playhead_frame, expected);
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some()
            || studio.publication_rebuild_needed
            || studio.deferred_publication_refresh.is_some()
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(
                Instant::now() < deadline,
                "rebased restart did not settle: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        studio.stop_playback();
        drop(studio);
    }

    #[test]
    fn handover_acknowledgement_binds_the_source_tempo_map() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) =
            two_armed_audio_studio(rate, "handover-source-map");
        install_private_alsa_driver(&mut studio);
        studio.playhead_frame = 48_000;
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
        let deadline = Instant::now() + Duration::from_secs(5);
        while telemetry.project_frame.load(Ordering::Relaxed) < 4_096 {
            assert!(Instant::now() < deadline, "initial playback did not advance");
            std::thread::sleep(Duration::from_millis(1));
        }
        let source_map = studio.project.tempo_map.clone();
        assert!(studio.schedule_publication_full_restart(None, None, None));
        let mut slower = source_map.clone();
        let _ = slower.insert(MusicalTime::ZERO, Tempo::from_bpm(60.0).unwrap());
        studio.project.tempo_map = slower.clone();
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_none() {
            studio.poll_publication_live_rebuild();
            assert!(
                Instant::now() < deadline,
                "handover restart never prepared: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let acknowledged = telemetry.stop_ack_frame.load(Ordering::Relaxed);
        assert!(acknowledged > 0);
        let expected =
            RestartOrigin::new(acknowledged, rate, &source_map).resolve(&slower, rate);
        assert!(expected > acknowledged, "half tempo must move the position later");
        assert_eq!(
            studio.playhead_frame, expected,
            "acknowledged frame was bound to the edited map instead of its source map"
        );
        assert_eq!(
            studio
                .publication_rebuild_job
                .as_ref()
                .unwrap()
                .expected_playhead,
            expected
        );
        studio.stop_playback();
        drop(studio);
    }

    #[test]
    fn blocked_restart_rebases_for_explicit_rate_change() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "restart-explicit-rate");
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "restart-explicit-rate.wav",
            160_000,
            0,
            8 * PPQ,
            None,
        );
        studio.settings.media_budget_mb = 512;
        studio.settings.config_dir = Some(dir.dir.join("config"));
        install_private_alsa_driver(&mut studio);
        studio.playhead_frame = 48_000;
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
        let deadline = Instant::now() + Duration::from_secs(5);
        while telemetry
            .arrangement_seek_revision
            .load(Ordering::Acquire)
            != studio.arrangement_seek_revision
            || telemetry.callbacks.load(Ordering::Acquire) == 0
        {
            assert!(Instant::now() < deadline, "initial playback did not start");
            std::thread::sleep(Duration::from_millis(1));
        }
        let gate = PrepGateGuard::media(&source, 1);
        assert!(studio.schedule_publication_full_restart(None, None, None));
        wait_for_publication_job(&mut studio, PublicationRebuildPurpose::FullRestart);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            studio.poll_publication_live_rebuild();
            assert!(Instant::now() < deadline, "restart worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        let origin = studio
            .publication_rebuild_job
            .as_ref()
            .expect("blocked restart")
            .expected_restart_origin
            .clone()
            .expect("bound restart origin");
        studio.set_preferred_sample_rate(Some(96_000));
        assert_eq!(studio.sample_rate, 96_000, "settings did not switch the clock");
        drop(gate);
        let gate = PrepGateGuard::media(&source, 1);
        let expected = origin.resolve(&studio.project.tempo_map, 96_000);
        assert!(expected > origin.frame, "rate change must move 48 kHz frames");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            studio.poll_publication_live_rebuild();
            if studio
                .publication_rebuild_job
                .as_ref()
                .is_some_and(|job| job.expected_playhead == expected)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "retry did not rebase to the explicit rate: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(studio.playhead_frame, expected);
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some()
            || studio.publication_rebuild_needed
            || studio.deferred_publication_refresh.is_some()
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(
                Instant::now() < deadline,
                "explicit-rate restart did not settle: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        studio.stop_playback();
        drop(studio);
    }

    #[test]
    fn obsolete_restart_does_not_overwrite_newer_stop_destination() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) =
            two_armed_audio_studio(rate, "restart-stop-destination");
        let source = add_streamed_test_clip(
            &mut studio,
            &dir.dir,
            rate,
            "restart-stop-destination.wav",
            160_000,
            0,
            8 * PPQ,
            None,
        );
        studio.settings.media_budget_mb = 512;
        install_private_alsa_driver(&mut studio);
        studio.playhead_frame = 48_000;
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
        let deadline = Instant::now() + Duration::from_secs(5);
        while telemetry
            .arrangement_seek_revision
            .load(Ordering::Acquire)
            != studio.arrangement_seek_revision
            || telemetry.callbacks.load(Ordering::Acquire) == 0
        {
            assert!(Instant::now() < deadline, "initial playback did not start");
            std::thread::sleep(Duration::from_millis(1));
        }
        let gate = PrepGateGuard::media(&source, 1);
        assert!(studio.schedule_publication_full_restart(None, None, None));
        wait_for_publication_job(&mut studio, PublicationRebuildPurpose::FullRestart);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            studio.poll_publication_live_rebuild();
            assert!(Instant::now() < deadline, "restart worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut slower = studio.project.tempo_map.clone();
        let _ = slower.insert(MusicalTime::ZERO, Tempo::from_bpm(60.0).unwrap());
        studio.project.tempo_map = slower;
        studio.stop_playback();
        assert_eq!(studio.playhead_frame, 0, "Stop must leave the transport at zero");
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some() {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(
                Instant::now() < deadline,
                "obsolete restart was not retired after Stop: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            studio.playhead_frame, 0,
            "obsolete tempo-map result overwrote Stop's destination"
        );
        assert!(studio.deferred_publication_refresh.is_none());
        drop(studio);
    }

    #[test]
    fn saturated_reacquisition_stays_requested_until_a_worker_owns_it() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "saturated-reacquire");
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        let telemetry = Arc::clone(studio.driver.as_ref().unwrap().telemetry());
        let deadline = Instant::now() + Duration::from_secs(5);
        while telemetry.project_frame.load(Ordering::Relaxed) < 4_096 {
            assert!(Instant::now() < deadline, "initial playback did not advance");
            std::thread::sleep(Duration::from_millis(1));
        }
        let permits: Vec<_> = (0..STUDIO_MEDIA_OWNERSHIP_LIMIT)
            .filter_map(|_| studio.media_ownership.try_acquire())
            .collect();
        assert_eq!(permits.len(), STUDIO_MEDIA_OWNERSHIP_LIMIT);
        // The destination rate changes before admission succeeds. The
        // converted restart coordinate must survive the deferred admission.
        studio.settings.preferred_sample_rate = Some(96_000);
        assert!(studio.schedule_publication_full_restart(None, None, None));
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.pending_driver_handover.is_some() {
            studio.poll_publication_live_rebuild();
            assert!(Instant::now() < deadline, "handover acknowledgement timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        let acknowledged = telemetry.stop_ack_frame.load(Ordering::Relaxed);
        assert!(acknowledged > 0, "handover acknowledged frame zero");
        let expected = RestartOrigin::new(acknowledged, rate, &studio.project.tempo_map)
            .resolve(&studio.project.tempo_map, 96_000);
        assert_eq!(
            studio.playhead_frame, expected,
            "deferred admission discarded the converted restart destination"
        );
        assert_ne!(studio.playhead_frame, acknowledged);
        for _ in 0..3 {
            studio.poll_publication_live_rebuild();
            assert!(studio.publication_rebuild_job.is_none());
            assert!(
                studio.publication_rebuild_needed,
                "deferred admission cleared the reacquisition request"
            );
            assert_eq!(
                studio.deferred_publication_refresh,
                Some(DeferredPublicationRefresh::FullRestart)
            );
        }
        drop(permits);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some()
            || studio.publication_rebuild_needed
            || studio.deferred_publication_refresh.is_some()
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(
                Instant::now() < deadline,
                "reacquisition after saturation timed out: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.playing && studio.driver.is_some(), "output was not reacquired");
        assert_eq!(
            studio.driver.as_ref().unwrap().info().sample_rate,
            96_000,
            "reacquisition did not open the converted destination rate"
        );
        studio.stop_playback();
        drop(studio);
    }

    #[test]
    fn obsolete_disconnected_refresh_reconciles_newer_queued_take() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices, _source, held) =
            resident_publication_studio(rate, "obsolete-disconnect-queued");
        let fanout = prepare_blocked_queued_publication(&mut studio, rate, false);
        assert!(studio.pending_queued_resume.is_some());
        let old_instance = studio.playback_instance.wrapping_sub(1);
        {
            let job = studio.publication_rebuild_job.as_mut().expect("blocked job");
            job.purpose = PublicationRebuildPurpose::LiveRefresh;
            job.expected_playback_instance = Some(old_instance);
            let (sender, receiver) = std::sync::mpsc::channel();
            drop(sender);
            job.receiver = receiver;
        }
        studio.error = None;
        studio.poll_publication_live_rebuild();
        assert!(
            studio
                .publication_rebuild_job
                .as_ref()
                .is_some_and(|job| matches!(job.purpose, PublicationRebuildPurpose::QueuedMedia)),
            "obsolete disconnected refresh left the newer queued take without a worker: \
             pending={} job={} needed={} deferred={:?} failure={} error={:?}",
            studio.pending_queued_resume.is_some(),
            studio.publication_rebuild_job.is_some(),
            studio.publication_rebuild_needed,
            studio.deferred_publication_refresh,
            studio.publication_failure.is_some(),
            studio.error,
        );
        studio.cancel_pending_queued_recording(None);
        drop(held);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some()
            || studio.publication_rebuild_needed
            || studio.deferred_publication_refresh.is_some()
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(Instant::now() < deadline, "queued reconciliation cleanup timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.recorder.is_none(), "canceled queued take started");
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn ownership_follows_detached_preparation_worker_until_it_exits() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, dir, _devices) = two_armed_audio_studio(rate, "ownership-worker");
        let source = dir.dir.join("ownership-worker.wav");
        write_test_stereo_wav(&source, rate, 160_000);
        studio.media_loader =
            MediaLoader::new(dir.dir.join("ownership-worker-cache"), true).with_resident_threshold(0);
        studio.decode_cached(&source).unwrap();
        assert!(matches!(studio.media[&source].asset.as_ref(), AudioAsset::Streamed(_)));
        let mut media_track = Track::new(30, "Streamed", TrackKind::Audio);
        media_track.clips.push(Clip {
            id: 90,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Audio(AudioClip::new(source.clone())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks.push(media_track);
        studio.history = ProjectHistory::new(&studio.project);
        studio.settings.media_budget_mb = 512;
        assert!(
            !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire),
            "another media preparation gate is active"
        );
        let gate = PrepGateGuard::media(&source, 1);
        let outcome = studio.spawn_publication_rebuild(
            false,
            studio.project.tempo_map.clone(),
            false,
            PublicationRebuildPurpose::LiveRefresh,
            None,
            None,
            None,
        );
        assert!(outcome.is_prepared(), "{outcome:?}");
        assert_eq!(
            studio.media_ownership.outstanding(),
            1,
            "one admitted preparation"
        );
        assert_eq!(
            studio
                .publication_rebuild_job
                .as_ref()
                .expect("prepared job")
                .ownership
                .shared_owners(),
            2,
            "worker must share the job's admission permit"
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while !TEST_MEDIA_PREP_WAITING.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "preparation worker never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            studio.media_ownership.outstanding(),
            1,
            "worker shares the admitted permit while blocked"
        );
        let job = studio.publication_rebuild_job.take().expect("prepared job");
        studio.defer_retirement_job(publication_retirement_job(job));
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.media_ownership.outstanding() > 1 {
            assert!(
                Instant::now() < deadline,
                "retirement did not release the receiver-side permit"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            studio.media_ownership.outstanding(),
            1,
            "detached worker lost its ownership permit before exiting"
        );
        gate.release();
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.media_ownership.outstanding() > 0 {
            assert!(
                Instant::now() < deadline,
                "detached worker ownership did not release after exit"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn synchronous_replacement_admits_bounded_ownership_and_drop_retires_deferred_jobs() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "sync-ownership");
        let permits: Vec<_> = (0..STUDIO_MEDIA_OWNERSHIP_LIMIT)
            .filter_map(|_| studio.media_ownership.try_acquire())
            .collect();
        assert_eq!(permits.len(), STUDIO_MEDIA_OWNERSHIP_LIMIT);
        let error = match studio.prepare_live_media(false) {
            Ok(_) => panic!("saturated ownership unexpectedly prepared media"),
            Err(error) => error,
        };
        assert!(error.contains("audio cleanup is still running"), "{error}");
        drop(permits);
        let prepared = studio.prepare_live_media(false).expect("ownership free");
        drop(prepared);
        let marker = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&marker);
        studio
            .deferred_retirements
            .push(Box::new(move || flag.store(true, Ordering::Release)));
        drop(studio);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !marker.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "Studio drop discarded deferred retirement");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn metronome_changes_invalidate_queued_recording_plan() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices, _source, held) =
            resident_publication_studio(rate, "metronome-plan");
        let fanout = prepare_blocked_queued_publication(&mut studio, rate, false);
        assert!(studio.pending_queued_resume.is_some());
        let revision = studio.recording_plan_revision;
        let enabled = studio.project.metronome_enabled;
        studio.set_metronome_enabled(!enabled);
        assert!(
            studio.pending_queued_resume.is_none(),
            "UI metronome change left a queued take bound to the old plan"
        );
        assert!(studio.recording_plan_revision > revision);
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("recording plan changed")),
            "{:?}",
            studio.error
        );
        let revision = studio.recording_plan_revision;
        studio.midi_transport_action(TransportAction::Metronome);
        assert!(
            studio.recording_plan_revision > revision,
            "mapped MIDI metronome change did not advance the plan revision"
        );
        assert_eq!(studio.project.metronome_enabled, enabled);
        drop(held);
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_some()
            || studio.publication_rebuild_needed
            || studio.deferred_publication_refresh.is_some()
        {
            let started = Instant::now();
            studio.poll_publication_live_rebuild();
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(Instant::now() < deadline, "metronome cleanup timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(studio);
        drop(fanout);
    }

    #[test]
    fn discarded_prepared_work_keeps_admission_until_destruction_finishes() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (studio, dir, _devices) = two_armed_audio_studio(rate, "discard-ownership");
        let source = dir.dir.join("discard-blocked.wav");
        let (gate, work) = blocked_prepared_live_media_work(&dir.dir, &source, rate);
        let (_sender, receiver) = std::sync::mpsc::channel();
        let mut job = dummy_publication_job(receiver);
        job.ownership = studio
            .media_ownership
            .try_acquire()
            .expect("studio ownership permit");
        let retirement = discard_publication_job(job, Ok(work));
        let handle = std::thread::spawn(retirement);
        let deadline = Instant::now() + Duration::from_secs(5);
        while studio.media_ownership.outstanding() == 0 {
            assert!(
                Instant::now() < deadline,
                "discard released admission before it even started"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(
            studio.media_ownership.outstanding(),
            1,
            "permit released while blocking destruction was still running"
        );
        gate.release();
        drop(gate);
        handle.join().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while studio.media_ownership.outstanding() > 0 {
            assert!(Instant::now() < deadline, "admission did not release after destruction");
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(studio);
    }

    #[test]
    fn retirement_worker_survives_injected_panic() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        assert!(retire_off_ui(|| panic!("injected retirement panic")).is_ok());
        let marker = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&marker);
        assert!(retire_off_ui(move || flag.store(true, Ordering::Release)).is_ok());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !marker.load(Ordering::Acquire) {
            assert!(
                Instant::now() < deadline,
                "retirement worker did not recover after an injected panic"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let later = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&later);
        assert!(retire_off_ui(move || flag.store(true, Ordering::Release)).is_ok());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !later.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "retirement worker was permanently disabled");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn deferred_restart_prepares_for_the_playback_view() {
        let _serial = NEW_RECORDING_TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        let rate = 48_000_u32;
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "restart-view");
        install_private_alsa_driver(&mut studio);
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        studio.playback_view = View::Session;
        studio.view = View::Arrangement;
        clear_snapshot_session_flags();
        assert!(studio.schedule_publication_full_restart(None, None, None));
        let deadline = Instant::now() + Duration::from_secs(10);
        while studio.publication_rebuild_job.is_none() {
            studio.poll_publication_live_rebuild();
            assert!(
                Instant::now() < deadline,
                "handover restart never prepared: {:?} {}",
                studio.error,
                studio.status
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let flags = snapshot_session_flags();
        assert_eq!(
            flags.last().copied(),
            Some(true),
            "deferred FullRestart prepared Arrangement media for Session playback: {flags:?}"
        );
        if let Some(job) = studio.publication_rebuild_job.take() {
            studio.defer_retirement_job(publication_retirement_job(job));
        }
        drop(studio);
    }
}

/// Best-effort output latency prediction for probe reporting only. Starts a
/// short silent stream so CPAL can report callback-to-playback delay; this is
/// never used as an acoustic round-trip measurement.
fn probe_output_delay_us(rate: u32) -> u64 {
    let mut builder = GraphBuilder::new(rate);
    builder.add_node(NodeSpec::master(MASTER_ID));
    let Ok(graph) = builder.build() else {
        return 0;
    };
    let config = DriverConfig {
        sample_rate: rate,
        backend_preference: Backend::PulseAudio,
        promote_realtime: false,
        ..DriverConfig::default()
    };
    match AudioDriver::start(graph, &config) {
        Ok(driver) => {
            // The USB interface can be slow to restart its output callback
            // right after a capture stream closes; poll briefly for the
            // first real timestamp instead of reporting a false zero.
            let telemetry = driver.telemetry();
            let mut delay = 0;
            for _ in 0..60 {
                delay = telemetry.predicted_playback_delay_us.load(Ordering::Relaxed);
                if delay > 0 && telemetry.callbacks.load(Ordering::Relaxed) >= 1 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            delay
        }
        Err(error) => {
            eprintln!("Output delay prediction unavailable: {error}");
            0
        }
    }
}

pub fn probe_live_capture() -> Result<(), String> {
    let rate = Studio::negotiate_sample_rate();
    let sources = Studio::available_input_devices()?;
    let source = select_capture_source(None, &sources)?;
    let path = std::env::temp_dir().join(format!(
        "rustie-input-probe-{}-{}.wav", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map_err(|e|e.to_string())?.as_nanos()));
    let partial = partial_path(&path);
    let result = (|| -> Result<(),String> {
        let open_at=std::time::Instant::now();
        let monitor = Arc::new(RecordingMonitor::new());
        let channels = InputChannelMap::default().for_source(source.channels);
        let mut input = CaptureInput::open(source, channels, rate, CAPTURE_FRAGMENT_FRAMES, Arc::clone(&monitor))?;
        input.wait_ready()?;
        let parts = input.prepare_take(&path, rate, channels, None)?;
        let armed_ns = arm_capture(&parts.clock);
        let open_ms=open_at.elapsed().as_millis();
        let started_at=std::time::Instant::now();
        std::thread::sleep(Duration::from_millis(350));
        drop(parts.stream); // stop hardware callback before draining and finalizing WAV
        let capture_elapsed_ms=started_at.elapsed().as_millis();
        parts.stopped.store(true,Ordering::Release);
        let frames=parts.writer.join().map_err(|_|"WAV writer panicked".to_string())??.frames();
        finalize_take(&partial, &path)?;
        let wav=hound::WavReader::open(&path).map_err(|e|e.to_string())?;
        if frames<rate as u64 / 10 || wav.spec().sample_rate!=rate {
            return Err(format!("Short or incorrectly clocked recording: {frames} frames at {rate}Hz, last backend-reported input age {:.0}ms", parts.clock.input_age_ns.load(Ordering::Relaxed) as f64/1_000_000.0));
        }
        let first_capture = parts.clock.first_capture.load(Ordering::Acquire);
        let first_buffer_frames = if first_capture == u64::MAX {
            0
        } else {
            ns_to_frames(first_capture.saturating_sub(armed_ns), rate)
        };
        let output_delay_us = probe_output_delay_us(rate);
        let output_delay_frames = ns_to_frames(output_delay_us.saturating_mul(1_000), rate);
        println!("Live capture probe PASSED: source={}, rate={}Hz, frames={}, dropped={}, monitor_frames={}, opened={}ms, captured={}ms, wav_duration={:.1}ms, first_buffer={:.2}ms, output_delay_prediction={:.2}ms, net_alignment_offset={:+.2}ms, wav_channels={}, wav_bits={} (temporary WAV removed)",
            source.label,rate,frames,parts.dropped.load(Ordering::Relaxed),monitor.next_index(),
            open_ms,capture_elapsed_ms,frames as f64*1000.0/rate as f64,
            first_buffer_frames as f64*1000.0/rate as f64,
            output_delay_frames as f64*1000.0/rate as f64,
            (first_buffer_frames as i64 - output_delay_frames as i64) as f64*1000.0/rate as f64,
            wav.spec().channels,wav.spec().bits_per_sample);
        Ok(())
    })();
    let _=fs::remove_file(&path); // discard captured audio on success or failure
    let _=fs::remove_file(&partial);
    result
}

/// Device-free reproduction of the exact take pipeline: ring buffer, WAV
/// writer, finalize/rename and header validation. A 220 Hz bed plus a click
/// at exactly 2.000 s lets the probe report expected versus actual transient
/// position. This is synthetic evidence, not a microphone or loopback test.
pub fn probe_synthetic_recording() -> Result<(), String> {
    let rate = Studio::negotiate_sample_rate();
    let frames = rate as u64 * 10;
    let transient_at = rate as u64 * 2;
    let path = std::env::temp_dir().join(format!(
        "rustie-synthetic-recording-probe-{}-{}.wav", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map_err(|e|e.to_string())?.as_nanos()));
    let partial = partial_path(&path);
    let result = (|| -> Result<(), String> {
        let (mut producer, consumer) = rtrb::RingBuffer::<StereoFrame>::new(
            usize::try_from(frames).unwrap_or(usize::MAX).saturating_add(1024));
        let stopped = Arc::new(AtomicBool::new(false));
        let writer = spawn_wav_writer(partial.clone(), consumer, Arc::clone(&stopped), rate, 2, Arc::new(CapturePreview::new()))?;
        let mut phase = 0.0_f32;
        let step = std::f32::consts::TAU * 220.0 / rate as f32;
        for index in 0..frames {
            let click = index >= transient_at && index < transient_at + 64;
            let sample = if click {
                0.9 * if index == transient_at { 1.0 } else { -1.0 }
            } else {
                0.05 * phase.sin()
            };
            phase += step;
            producer
                .push(StereoFrame { left: sample, right: -sample })
                .map_err(|_| "Synthetic capture ring unexpectedly full".to_string())?;
        }
        stopped.store(true, Ordering::Release);
        let written = writer.join().map_err(|_| "WAV writer panicked".to_string())??.frames();
        finalize_take(&partial, &path)?;
        let mut wav = hound::WavReader::open(&path).map_err(|e| e.to_string())?;
        let spec = wav.spec();
        let samples = wav.samples::<f32>().collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        if written != frames || samples.len() as u64 != frames * 2 {
            return Err(format!(
                "Synthetic take length mismatch: written={written}, samples={}, expected_frames={frames}",
                samples.len()));
        }
        let actual = samples
            .as_chunks::<2>().0.iter()
            .position(|frame| frame[0].abs() > 0.5)
            .map(|index| index as u64)
            .ok_or("Synthetic click was not found in the WAV")?;
        if actual != transient_at {
            return Err(format!("Synthetic transient found at frame {actual}, expected {transient_at}"));
        }
        if spec.channels != 2 || spec.sample_rate != rate || spec.bits_per_sample != 32
            || spec.sample_format != hound::SampleFormat::Float {
            return Err(format!("Synthetic WAV header wrong: {spec:?}"));
        }
        println!(
            "Synthetic 10s recording probe PASSED: rate={rate}Hz, frames={written}, duration={:.3}s, channels={}, bits={}, transient_expected_frame={transient_at}, transient_actual_frame={actual}, delta_frames={}, peak_window={:.2}",
            written as f64 / rate as f64,
            spec.channels,
            spec.bits_per_sample,
            actual as i64 - transient_at as i64,
            samples.iter().fold(0.0_f32, |peak, sample| peak.max(sample.abs())),
        );
        Ok(())
    })();
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(&partial);
    result
}

#[cfg(test)]
mod monitoring_tests {
    use super::*;

    fn studio() -> Studio {
        let ctx = eg_test_context();
        let creation = eframe::CreationContext::_new_kittest(ctx);
        let mut studio = Studio::new(&creation, None);
        studio.project.tracks.clear();
        studio
    }

    fn feed(studio: &Studio, track: u64, level: f32, frames: usize) {
        let ring = &studio.track_monitors[&track];
        for _ in 0..frames {
            ring.write(StereoFrame { left: level, right: level });
        }
    }

    /// Render with the transport stopped (the monitor stream), feeding both
    /// rings as a capture callback would.
    fn stopped_peak(studio: &mut Studio, tracks: &[(u64, f32)]) -> f32 {
        let mut graph = studio.compiled_graph().unwrap();
        let mut peak = 0.0_f32;
        for frame in 0..512_u64 {
            for &(track, level) in tracks {
                feed(studio, track, level, 1);
            }
            let out = graph.render_midi_frame(frame);
            peak = peak.max(out.left.abs());
        }
        peak
    }

    #[test]
    fn arming_monitors_through_the_channel_without_touching_the_transport() {
        let mut studio = studio();
        studio.add_audio_track();
        let first = studio.selected_track.unwrap();
        studio.add_audio_track();
        let second = studio.selected_track.unwrap();
        let playing = studio.playing;
        let playhead = studio.playhead_frame;

        // Disarmed: the monitor nodes exist but are silent.
        assert_eq!(stopped_peak(&mut studio, &[(first, 0.2), (second, 0.1)]), 0.0);

        studio.toggle_arm(first);
        assert_eq!(studio.playing, playing, "arming never starts or stops playback");
        assert_eq!(studio.playhead_frame, playhead, "arming never moves the playhead");
        let one = stopped_peak(&mut studio, &[(first, 0.2), (second, 0.1)]);
        assert!((one - 0.2).abs() < 0.01, "armed input heard at unity: {one}");

        studio.toggle_arm(second);
        let both = stopped_peak(&mut studio, &[(first, 0.2), (second, 0.1)]);
        assert!((both - 0.3).abs() < 0.01, "two armed inputs heard at once: {both}");

        // The channel's fader applies to what you monitor.
        studio.project.track_mut(first).unwrap().volume = 0.5;
        let faded = stopped_peak(&mut studio, &[(first, 0.2), (second, 0.0)]);
        assert!((faded - 0.1).abs() < 0.01, "monitor follows the fader: {faded}");

        studio.toggle_arm(first);
        studio.toggle_arm(second);
        assert_eq!(stopped_peak(&mut studio, &[(first, 0.2), (second, 0.1)]), 0.0);
    }

    #[test]
    fn monitoring_has_no_prompt_checkbox_or_setting() {
        let sources = [
            include_str!("studio.rs"),
            include_str!("studio_devices.rs"),
            include_str!("studio_recording.rs"),
            include_str!("studio_views.rs"),
        ];
        let needle = concat!("input_monitor", "_enabled");
        let label = concat!("Monitor input", " during recording");
        for source in sources {
            assert!(!source.contains(needle), "monitoring must not be a setting");
            assert!(!source.contains(label), "monitoring must not be a checkbox");
        }
    }

}
