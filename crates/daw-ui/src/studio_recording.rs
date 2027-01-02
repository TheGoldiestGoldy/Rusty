// SPDX-License-Identifier: GPL-3.0-or-later
// PulseAudio microphone capture. The capture sink enqueues frames for a
// separate WAV worker without disk access, locks, or allocations.
// All files are saved outside the application/repository under ~/Music.

use super::studio_input_open::QUEUED_BEHIND_INPUT;
use super::studio_sound_arrival::SoundArrival;
use super::*;

use daw_engine::media::RecordingIndex;

use futures::executor::block_on;

pub(super) struct ActiveRecording {
    pub(super) input_stream: Option<PinnedCaptureStream>,
    #[cfg(feature = "native-pipewire")]
    pub(super) native: Option<Arc<NativeTakeStatus>>,
    pub(super) tap: Option<Arc<TrackCaptureStatus>>,
    pub(super) timing: Option<RecordingPlan>,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) worker: Option<std::thread::JoinHandle<Result<FinalizedRecording, String>>>,
    pub(super) dropped: Arc<AtomicU64>,
    pub(super) path: PathBuf,
    pub(super) track_id: u64,
    pub(super) start_frame: u64,
    pub(super) arm_frame: u64,
    pub(super) armed_ns: u64,
    pub(super) clock: Arc<CaptureClock>,
    pub(super) output_delay_frames: u64,
    pub(super) calibration: Option<CalibratedTake>,
    pub(super) preview: Arc<CapturePreview>,
    pub(super) alignment: RecordingAlignment,
    pub(super) progress_frames: u64,
    pub(super) progress_at: std::time::Instant,
    /// Loop recording: the writer's closed passes and the one being written.
    pub(super) passes: Option<Arc<LoopPasses>>,
}

#[cfg(feature = "native-pipewire")]
pub(super) struct NativeTakeStatus {
    first_project_frame: AtomicU64,
    pub(super) interrupted: AtomicBool,
}

#[cfg(feature = "native-pipewire")]
impl NativeTakeStatus {
    pub(super) fn first_frame(&self) -> Option<u64> {
        let frame = self.first_project_frame.load(Ordering::Acquire);
        (frame != u64::MAX).then_some(frame)
    }
}

/// Predicted capture/playback geometry for one take. All values are estimates
/// derived from PulseAudio timing and CPAL output timestamps, never an acoustic round-trip
/// measurement. They are logged so alignment can be audited after a take.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct RecordingAlignment {
    open_ms: u64,
    first_buffer_frames: u64,
    pub(super) output_delay_frames: u64,
    pub(super) arm_frame: u64,
}

impl RecordingAlignment {
    pub(super) fn first_buffer_ms(self, rate: u32) -> f64 {
        self.first_buffer_frames as f64 * 1000.0 / rate as f64
    }
    pub(super) fn output_delay_ms(self, rate: u32) -> f64 {
        self.output_delay_frames as f64 * 1000.0 / rate as f64
    }
}

pub(super) fn ns_to_frames(ns: u64, rate: u32) -> u64 {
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
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        for worker in self.preview.take_secondary_workers().into_iter().flatten() {
            let _ = worker.join();
        }
    }
}

const PREVIEW_BINS: usize = 2048;

/// One lane of a shared-stream multi-target recording. The primary lane is
/// held directly by `ActiveRecording`; every additional armed track lives
/// here so existing single-take struct literals and UI readers stay intact.
pub(super) struct SecondaryTake {
    pub(super) path: PathBuf,
    pub(super) track_id: u64,
    pub(super) worker: Option<std::thread::JoinHandle<Result<FinalizedRecording, String>>>,
    pub(super) dropped: Arc<AtomicU64>,
    /// This lane's growing waveform, drawn on its own track.
    pub(super) preview: Arc<CapturePreview>,
    pub(super) calibration: Option<CalibratedTake>,
    pub(super) output_delay_frames: u64,
    pub(super) arm_frame: u64,
}

/// Route snapshot retained for one explicit Record press during finalization.
#[derive(Clone)]
pub(super) struct QueuedRecordIntent {
    pub(super) context_generation: u64,
    pub(super) cursor_frame: u64,
    /// Cursor translated into the saved project map that playback restarts on.
    pub(super) resolved_cursor_frame: u64,
    /// Complete recording plan (seek, gate, count-in, punch/loop) resolved in
    /// that same saved-map coordinate system for priming and publication.
    pub(super) plan: RecordingPlan,
    /// Monotonic revision of the plan inputs when this intent was captured.
    pub(super) plan_revision: u64,
    pub(super) sample_rate: u32,
    pub(super) audio_reconfig_generation: u64,
    pub(super) was_playing: bool,
    pub(super) transport_revision: u64,
    pub(super) view: View,
    pub(super) playback_view: View,
    pub(super) project_name: String,
    pub(super) project_path: Option<PathBuf>,
    pub(super) targets: Vec<QueuedCaptureTarget>,
    /// The track Record was pressed for without arming it first. It is armed
    /// once the take runs.
    pub(super) arm: Option<u64>,
    /// The press, or the moment the last take was saved if that is later.
    pub(super) ready_since: Instant,
}

#[derive(Clone)]
pub(super) struct QueuedCaptureTarget {
    pub(super) track_id: u64,
    pub(super) track_name: String,
    pub(super) source_id: cpal::DeviceId,
    source_saved_id: String,
    source_label: String,
    pub(super) channels: InputChannelMap,
    jack_peers: Option<Vec<Vec<String>>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TransportRecordControl {
    pub(super) icon: &'static str,
    pub(super) on: bool,
    pub(super) help: std::borrow::Cow<'static, str>,
}

/// Explicit result of publishing one finalized take. Restart eligibility and
/// capture integrity never depend on transient UI error text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PublicationOutcome {
    pub(super) committed: bool,
    capture_clean: bool,
    restart_eligible: bool,
    pub(super) warning: Option<String>,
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

    pub(super) fn warning(message: String) -> Self {
        Self {
            committed: true,
            capture_clean: false,
            restart_eligible: false,
            warning: Some(message),
        }
    }

    pub(super) fn failed() -> Self {
        Self::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CaptureFaultKind {
    Overflow,
    Discontinuity,
    DeviceFailure,
    Stalled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CaptureFaultMetrics {
    pub(super) kind: CaptureFaultKind,
    pub(super) captured_frames: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CaptureFaultPosition {
    pub(super) metrics: CaptureFaultMetrics,
    pub(super) wav_frames: u64,
    leading_padding: u64,
    pub(super) project_frame: i64,
}

impl CaptureFaultPosition {
    fn from_lane(metrics: CaptureFaultMetrics, wav_frames: u64, origin_frame: i64) -> Self {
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

    pub(super) fn detail(self) -> String {
        format!(
            "captured frames: {}; WAV extent: {} frames; leading padding: {}; project position: frame {}",
            self.metrics.captured_frames, self.wav_frames, self.leading_padding, self.project_frame,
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

    pub(super) fn message(self, target: &str, suffix: &str) -> String {
        format!("{}; {}. {suffix}", self.cause_clause(target), self.detail(),)
    }
}

/// A loop take writes one WAV per pass, each placed at the same loop start.
/// Report cumulative capture/WAV extents separately from the pass number and
/// the current pass extent, and fold the project position back into the loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LoopCaptureFaultPosition {
    pub(super) metrics: CaptureFaultMetrics,
    pub(super) wav_frames: u64,
    leading_padding: u64,
    pass_number: u64,
    current_pass_frames: u64,
    pass_length: u64,
    pub(super) project_frame: i64,
}

impl LoopCaptureFaultPosition {
    pub(super) fn from_loop(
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
        let project_frame =
            loop_start.saturating_add(i64::try_from(current_pass_frames).unwrap_or(i64::MAX));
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

    pub(super) fn detail(self) -> String {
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

    pub(super) fn message(self, target: &str, suffix: &str) -> String {
        format!("{}; {}. {suffix}", self.cause_clause(target), self.detail())
    }
}

fn described_capture_fault(
    metrics: CaptureFaultMetrics,
    label: &str,
    wav_frames: u64,
    origin_frame: i64,
) -> String {
    CaptureFaultPosition::from_lane(metrics, wav_frames, origin_frame).message(
        label,
        "kept the contiguous prefix; review the take before using it.",
    )
}

pub(super) struct FinalizerRecovery {
    pub(super) slot: Arc<Mutex<Option<FinalizerWork>>>,
    pub(super) sender: std::sync::mpsc::Sender<Result<FinalizedGroup, String>>,
}

pub(super) type FinalizerSpawn = (
    std::sync::mpsc::Receiver<Result<FinalizedGroup, String>>,
    Option<std::thread::JoinHandle<()>>,
    Option<FinalizerRecovery>,
);

pub(super) struct FinalizationChannel {
    pub(super) generation: u64,
    pub(super) receiver: std::sync::mpsc::Receiver<Result<FinalizedGroup, String>>,
    pub(super) handle: Option<std::thread::JoinHandle<()>>,
    pub(super) recovery: Option<FinalizerRecovery>,
}

pub(super) struct FinalizedGroup {
    pub(super) generation: u64,
    pub(super) loader: MediaLoader,
    pub(super) primary: FinalizedLaneOutcome,
    pub(super) secondary: Vec<FinalizedLaneOutcome>,
    recovery_failure: bool,
}

pub(super) enum FinalizedLaneOutcome {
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

pub(super) struct FinalizerPreparation {
    pub(super) sample_rate: u32,
    pub(super) loader: MediaLoader,
    primary_path: PathBuf,
    secondary_paths: Vec<PathBuf>,
}

pub(super) struct FinalizerWork {
    pub(super) generation: u64,
    pub(super) clock: Arc<CaptureClock>,
    pub(super) stream: Option<PinnedCaptureStream>,
    stream_teardown: Option<std::sync::mpsc::Receiver<()>>,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) primary: Option<std::thread::JoinHandle<Result<FinalizedRecording, String>>>,
    pub(super) secondary: Vec<Option<std::thread::JoinHandle<Result<FinalizedRecording, String>>>>,
    preparation: Option<FinalizerPreparation>,
    recovery_failure: bool,
}

#[cfg(test)]
pub(super) type PublicationTestGate = Arc<(Mutex<bool>, std::sync::Condvar)>;

#[cfg(test)]
static TEST_PUBLICATION_GATE: Mutex<Option<(PathBuf, PublicationTestGate)>> = Mutex::new(None);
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
                            error: format!(
                                "cannot inspect destination {}: {error}",
                                path.display()
                            ),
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

/// Publish and load the passes of one loop recording, in order. Each pass is
/// hashed and decoded on its own, so many passes share the available cores
/// instead of holding up Stop one after another.
pub(super) fn prepare_finalized_passes(
    loader: &MediaLoader,
    sample_rate: u32,
    passes: Vec<(PathBuf, FinalizedRecording)>,
) -> (Vec<FinalizedLaneOutcome>, Vec<MediaLoader>) {
    let workers = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(8)
        .min(passes.len())
        .max(1);
    let share = passes.len().div_ceil(workers).max(1);
    let mut shares = Vec::with_capacity(workers);
    let mut passes = passes.into_iter().peekable();
    while passes.peek().is_some() {
        shares.push(passes.by_ref().take(share).collect::<Vec<_>>());
    }
    std::thread::scope(|scope| {
        let handles = shares
            .into_iter()
            .map(|share| {
                let mut loader = loader.worker_clone();
                scope.spawn(move || {
                    let lanes = share
                        .into_iter()
                        .map(|(path, take)| {
                            prepare_finalized_lane(&mut loader, sample_rate, &path, Ok(take), false)
                        })
                        .collect::<Vec<_>>();
                    (lanes, loader)
                })
            })
            .collect::<Vec<_>>();
        let mut lanes = Vec::new();
        let mut loaders = Vec::new();
        for handle in handles {
            match handle.join() {
                Ok((share, loader)) => {
                    lanes.extend(share);
                    loaders.push(loader);
                }
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        (lanes, loaders)
    })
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
            && self.secondary.iter().all(|worker| {
                worker
                    .as_ref()
                    .is_none_or(std::thread::JoinHandle::is_finished)
            })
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

    pub(super) fn run(mut self) -> FinalizedGroup {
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
                prepare_finalized_lane(
                    &mut loader,
                    preparation.sample_rate,
                    &path,
                    result,
                    group_mode,
                )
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

pub(super) struct FinishedLane {
    pub(super) track_id: u64,
    pub(super) path: PathBuf,
    pub(super) calibration: Option<CalibratedTake>,
    pub(super) output_delay_frames: u64,
    pub(super) arm_frame: u64,
    pub(super) dropped: u64,
    pub(super) result: Result<FinalizedRecording, String>,
}

pub(super) struct GroupCandidate {
    pub(super) label: String,
    pub(super) track_id: u64,
    pub(super) path: PathBuf,
    pub(super) partial: PathBuf,
    pub(super) take: FinalizedRecording,
    pub(super) frames: u64,
    pub(super) start_frame: u64,
    source_trim: u64,
    pub(super) dropped: u64,
}

pub(super) struct PreparedGroupCommit {
    pub(super) label: String,
    pub(super) track_id: u64,
    pub(super) path: PathBuf,
    pub(super) frames: u64,
    pub(super) start_frame: u64,
    source_trim: u64,
    pub(super) dropped: u64,
}

pub(super) struct PublicationLane {
    pub(super) label: String,
    pub(super) track_id: u64,
    pub(super) path: PathBuf,
    pub(super) frames: u64,
    pub(super) start_frame: u64,
    source_trim: u64,
    pub(super) dropped: u64,
    pub(super) prepared: Option<PreparedAudio>,
}

pub(super) struct AddedTrackRollback {
    pub(super) next_id: u64,
    pub(super) selected_track: Option<u64>,
    pub(super) selected_clip: Option<u64>,
    pub(super) dirty: bool,
    pub(super) status: String,
    pub(super) track_count: usize,
}

impl Studio {
    fn rollback_added_audio_track(&mut self, snapshot: &AddedTrackRollback, track_id: u64) {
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
pub(super) struct ResolvedInputRoute {
    pub(super) track_id: u64,
    pub(super) input: Option<String>,
    pub(super) input_id: Option<String>,
    pub(super) channels: Option<RecordInputChannels>,
}

#[derive(Default)]
pub(super) struct CaptureControl {
    pub(super) secondary: Vec<SecondaryTake>,
    finalization: Option<FinalizationChannel>,
    pub(super) queued: Option<QueuedRecordIntent>,
    lane_peaks: Vec<(u64, Arc<AtomicU32>)>,
    pub(super) routes: Vec<ResolvedInputRoute>,
}

pub(super) struct CapturePreview {
    pub(super) bins: Mutex<PreviewBins>,
    pub(super) control: Mutex<CaptureControl>,
}

pub(super) struct PreviewBins {
    pub(super) peaks: [f32; PREVIEW_BINS],
    pub(super) len: usize,
    pub(super) frames_per_bin: u64,
}

impl CapturePreview {
    pub(super) fn new() -> Self {
        Self {
            bins: Mutex::new(PreviewBins {
                peaks: [0.0; PREVIEW_BINS],
                len: 0,
                frames_per_bin: 256,
            }),
            control: Mutex::new(CaptureControl::default()),
        }
    }

    pub(super) fn snapshot(&self) -> (u64, Vec<f32>) {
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
        self.control.lock().unwrap().secondary.iter().any(|lane| {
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

    pub(super) fn secondary_track_ids(&self) -> Vec<u64> {
        self.control
            .lock()
            .unwrap()
            .secondary
            .iter()
            .map(|lane| lane.track_id)
            .collect()
    }

    /// The growing waveform of every other lane of a multi-track take.
    pub(super) fn secondary_previews(&self) -> Vec<(u64, Arc<CapturePreview>)> {
        self.control
            .lock()
            .unwrap()
            .secondary
            .iter()
            .map(|lane| (lane.track_id, Arc::clone(&lane.preview)))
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

    pub(super) fn begin_finalization(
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

    pub(super) fn is_finalizing(&self) -> bool {
        self.control.lock().unwrap().finalization.is_some()
    }

    fn poll_finalization(&self) -> Option<Result<FinalizedGroup, String>> {
        let mut control = self.control.lock().unwrap();
        let expected = control.finalization.as_ref()?.generation;
        let abandoned = {
            let channel = control.finalization.as_mut()?;
            if let Some(recovery) = channel.recovery.as_ref() {
                if let Some(handle) =
                    try_spawn_finalizer_worker(Arc::clone(&recovery.slot), recovery.sender.clone())
                {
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
        let ready: Result<FinalizedGroup, String> =
            match control.finalization.as_ref()?.receiver.try_recv() {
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
            Ok(group) if group.generation != expected => {
                Err("recording finalization result did not match the capture generation".into())
            }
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
                if let Some(handle) =
                    try_spawn_finalizer_worker(Arc::clone(&recovery.slot), recovery.sender.clone())
                {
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

    pub(super) fn has_queued(&self) -> bool {
        self.control.lock().unwrap().queued.is_some()
    }

    fn take_queued(&self) -> Option<QueuedRecordIntent> {
        self.control.lock().unwrap().queued.take()
    }

    fn set_routes(&self, routes: Vec<ResolvedInputRoute>) {
        self.control.lock().unwrap().routes = routes;
    }

    pub(super) fn routes(&self) -> Vec<ResolvedInputRoute> {
        self.control.lock().unwrap().routes.clone()
    }
}

impl PreviewBins {
    pub(super) fn push(&mut self, peak: f32) -> u64 {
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

pub(super) fn audio_placement_offset_frames(audio: &AudioClip, rate: u32) -> i64 {
    let numerator = i128::from(audio.placement_offset_ns) * i128::from(rate);
    ((numerator + numerator.signum() * 500_000_000) / 1_000_000_000) as i64
}

#[cfg(test)]
thread_local! {
    pub(super) static TEST_TAKE_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    static TEST_FAIL_FINALIZER_SPAWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_FAIL_TEARDOWN_SPAWNS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

pub(super) fn take_directory() -> PathBuf {
    #[cfg(test)]
    if let Some(directory) = TEST_TAKE_DIR.with(|directory| directory.borrow().clone()) {
        return directory;
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("Music/Rusty Recordings")
}

pub(super) fn next_take_path(track_id: u64) -> Result<PathBuf, String> {
    let directory = take_directory();
    fs::create_dir_all(&directory).map_err(|error| format!("recording directory: {error}"))?;
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_millis());
    let mut path = directory.join(format!("Take-{timestamp}-{track_id}.wav"));
    let mut suffix = 1;
    while path.exists() || partial_path(&path).exists() {
        path = directory.join(format!("Take-{timestamp}-{track_id}-{suffix}.wav"));
        suffix += 1;
    }
    Ok(path)
}

pub(super) fn spawn_wav_writer(
    path: PathBuf,
    consumer: rtrb::Consumer<StereoFrame>,
    stopped: Arc<AtomicBool>,
    rate: u32,
    channels: u16,
    preview: Arc<CapturePreview>,
) -> Result<std::thread::JoinHandle<Result<FinalizedRecording, String>>, String> {
    spawn_wav_writer_until(
        path,
        consumer,
        move || stopped.load(Ordering::Acquire),
        rate,
        channels,
        preview,
        None,
        None,
    )
}

/// Loop recording (brief 210). The writer closes the current pass after
/// `length` frames of the monotonic capture stream and continues in a new
/// file it claims itself, so a pass is never overwritten or reused. Closed
/// passes wait here, with the path they are published under, for the UI.
pub(super) struct LoopPasses {
    pub(super) length: u64,
    pub(super) base: PathBuf,
    /// Maximum passes this recording may produce (remaining track lane
    /// capacity when the take started). The writer stops at the first loop
    /// boundary that would exceed it, so completed handles stay bounded.
    max_passes: usize,
    pub(super) limit_reached: AtomicBool,
    pub(super) completed: Mutex<Vec<(PathBuf, FinalizedRecording)>>,
    /// Final path of the pass being written (its `.partial` is on disk).
    pub(super) current: Mutex<PathBuf>,
}

impl LoopPasses {
    #[cfg(test)]
    pub(super) fn new(length: u64, base: PathBuf) -> Arc<Self> {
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
        let stem = self
            .base
            .file_stem()
            .map_or_else(|| "take".into(), |stem| stem.to_string_lossy().into_owned());
        for suffix in 0..10_000 {
            let name = if suffix == 0 {
                format!("{stem}-pass{number}.wav")
            } else {
                format!("{stem}-pass{number}-{suffix}.wav")
            };
            let path = self.base.with_file_name(name);
            if path.exists() {
                continue;
            }
            match fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(partial_path(&path))
            {
                Ok(file) => return Ok((path, file)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(format!("create loop pass {}: {error}", path.display())),
            }
        }
        Err(format!(
            "no free name for loop pass {number} beside {}",
            self.base.display()
        ))
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_wav_writer_until(
    path: PathBuf,
    mut consumer: rtrb::Consumer<StereoFrame>,
    stopped: impl Fn() -> bool + Send + 'static,
    rate: u32,
    channels: u16,
    preview: Arc<CapturePreview>,
    capture_clock: Option<Arc<CaptureClock>>,
    passes: Option<Arc<LoopPasses>>,
) -> Result<std::thread::JoinHandle<Result<FinalizedRecording, String>>, String> {
    spawn_wav_writer_from(
        path,
        move |_| consumer.pop().ok(),
        stopped,
        rate,
        channels,
        preview,
        capture_clock,
        passes,
    )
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
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|error| format!("create recording {}: {error}", path.display()))?;
    #[cfg(test)]
    if let Some(outcome) = TEST_NEXT_WRITER_OUTCOMES.with(|slot| slot.borrow_mut().pop_front())
        && let Some(error) = outcome
    {
        drop(file);
        return std::thread::Builder::new()
            .name("rustie-wav-recorder".into())
            .spawn(move || Err(error))
            .map_err(|e| format!("start wav writer: {e}"));
    }
    std::thread::Builder::new()
        .name("rustie-wav-recorder".into())
        .spawn(move || -> Result<FinalizedRecording, String> {
            write_take_from(
                file,
                next_frame,
                stopped,
                rate,
                channels,
                preview,
                capture_clock,
                passes,
            )
        })
        .map_err(|e| {
            let _ = fs::remove_file(path);
            format!("start wav writer: {e}")
        })
}

/// Hound writes 32-bit float as WAVE_FORMAT_EXTENSIBLE: 68 bytes, the last four
/// holding the size of the audio that follows.
const WAV_HEADER_BYTES: u64 = 68;
/// WAV sizes are 32-bit. Stop short of the limit, on a whole frame.
const WAV_MAX_DATA_BYTES: u64 = u32::MAX as u64 - 4096;

/// The longest take one WAV file can hold.
fn wav_frame_limit(channels: u16) -> u64 {
    WAV_MAX_DATA_BYTES / (u64::from(channels) * 4)
}

/// Make an interrupted take readable: drop a torn last frame and write the
/// sizes that match what reached the disk. Best effort; the audio is untouched.
fn repair_interrupted_wav(file: &fs::File, channels: u16) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    let frame = u64::from(channels) * 4;
    let on_disk = file.metadata()?.len().saturating_sub(WAV_HEADER_BYTES);
    let data = on_disk.min(WAV_MAX_DATA_BYTES) / frame * frame;
    if data == 0 {
        return Ok(());
    }
    // Sizes first: a reader ignores bytes past them if the truncation fails.
    // On a full copy-on-write disk even these can fail; the last checkpoint
    // then still describes a readable take.
    file.write_all_at(&(data as u32).to_le_bytes(), WAV_HEADER_BYTES - 4)?;
    file.write_all_at(&((data + WAV_HEADER_BYTES - 8) as u32).to_le_bytes(), 4)?;
    file.set_len(WAV_HEADER_BYTES + data)
}

/// One finalized-on-close WAV and its streaming index.
pub(super) struct PassFile {
    /// Taken by `finish`, or by `Drop` before it repairs the header.
    pub(super) wav: Option<hound::WavWriter<std::io::BufWriter<fs::File>>>,
    pub(super) index: Option<RecordingIndex>,
    index_file: fs::File,
    pub(super) channels: u16,
    pub(super) frames: u64,
    /// Frames between header updates, so a crash loses at most about the last
    /// second instead of leaving a file that reads as empty.
    checkpoint: u64,
    pub(super) finished: bool,
}

impl PassFile {
    pub(super) fn open(file: fs::File, rate: u32, channels: u16) -> Result<Self, String> {
        let index_file = file.try_clone().map_err(|error| error.to_string())?;
        let index = RecordingIndex::new(rate, channels).map_err(|error| error.to_string())?;
        let spec = hound::WavSpec {
            channels,
            sample_rate: rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let wav = hound::WavWriter::new(std::io::BufWriter::new(file), spec)
            .map_err(|e| format!("create recording: {e}"))?;
        Ok(Self {
            wav: Some(wav),
            index: Some(index),
            index_file,
            channels,
            frames: 0,
            checkpoint: u64::from(rate).max(1),
            finished: false,
        })
    }

    pub(super) fn push(&mut self, frame: StereoFrame) -> Result<(), String> {
        if self.frames >= wav_frame_limit(self.channels) {
            return Err("the take reached the 4 GB size limit of a wav file".into());
        }
        let (Some(wav), Some(index)) = (&mut self.wav, &mut self.index) else {
            return Err("the recording is already closed".into());
        };
        wav.write_sample(frame.left).map_err(|e| e.to_string())?;
        if self.channels == 2 {
            wav.write_sample(frame.right).map_err(|e| e.to_string())?;
        }
        index.push(frame);
        self.frames += 1;
        if self.frames.is_multiple_of(self.checkpoint) {
            wav.flush().map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<FinalizedRecording, String> {
        let (Some(wav), Some(index)) = (self.wav.take(), self.index.take()) else {
            return Err("the recording is already closed".into());
        };
        wav.finalize().map_err(|e| e.to_string())?;
        let file = self
            .index_file
            .try_clone()
            .map_err(|error| error.to_string())?;
        let take = index.finish(file).map_err(|error| error.to_string())?;
        self.finished = true;
        Ok(take)
    }
}

impl Drop for PassFile {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        // Closing the writer flushes what it can; repair after its last write.
        drop(self.wav.take());
        if let Err(error) = repair_interrupted_wav(&self.index_file, self.channels) {
            eprintln!("Rusty could not repair an interrupted recording: {error}");
        }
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
    write_take_from(
        file,
        move |_| consumer.pop().ok(),
        stopped,
        rate,
        channels,
        preview,
        capture_clock,
        passes,
    )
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
    if let Some(clock) = &capture_clock {
        clock
            .widest_lane
            .fetch_max(u32::from(channels), Ordering::Relaxed);
    }
    let mut pass = PassFile::open(file, rate, channels)?;
    let mut number = 1;
    let mut frames = 0_u64;
    let mut frames_per_bin = preview.bins.lock().unwrap().frames_per_bin;
    let mut peak = 0.0_f32;
    let write =
        |pass: &mut PassFile, number: &mut usize, frame: StereoFrame| -> Result<bool, String> {
            if let Some(passes) = &passes
                && pass.frames == passes.length
            {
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
                if frames == 0
                    && let Some(clock) = &capture_clock
                {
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
    // The callback counts a frame before it hands it over, and the engine
    // process can end in between. Silence takes the place of that one frame, so
    // that the take and all its tracks have the length that was counted.
    if passes.is_none()
        && let Some(clock) = &capture_clock
        && clock.failed.load(Ordering::Acquire)
    {
        let expected = clock.expected_wav_frames();
        if pass.frames == 0 && clock.committed_frames() == 1 {
            // No frame reached this lane, so it lacks the timed lead-in too.
            for _ in 0..expected {
                pass.push(StereoFrame::ZERO)?;
            }
        } else if pass.frames + 1 == expected {
            pass.push(StereoFrame::ZERO)?;
        }
    }
    pass.finish()
}

#[cfg(feature = "native-pipewire")]
pub(super) fn pipewire_track_channels(
    config: &daw_engine::driver_pipewire::PipeWireConfig,
    track: &Track,
) -> Option<RecordInputChannels> {
    match track
        .record_input_id
        .as_deref()
        .or(track.record_input.as_deref())
    {
        Some(selected) if config.input.as_deref() != Some(selected) => None,
        _ => Some(track.record_input_channels),
    }
}

const CAPTURE_FRAGMENT_FRAMES: u32 = 512;
/// How long the disk may stand still before a take ends. The buffer between
/// the sound and the writer of each lane is that long. It is made before the
/// take starts, and the audio thread only fills it.
const TAKE_BUFFER_SECONDS: usize = 10;
pub(super) const CAPTURE_OPEN_TIMEOUT: Duration = Duration::from_secs(2);
const CAPTURE_STALL_TIMEOUT: Duration = Duration::from_millis(1500);
const INPUT_DISCOVERY_INTERVAL: Duration = Duration::from_secs(2);

// A take owns its input until the last callback has finished.
pub(super) enum PinnedCaptureStream {
    Pulse {
        _stream: PulseCaptureStream,
    },
    Alsa {
        _stream: cpal::Stream,
        // Declared after the stream so the PCM closes before the card goes back.
        _card: Option<Arc<daw_engine::alsa_reserve::CardReservation>>,
    },
    Jack {
        _stream: cpal::Stream,
        route: Option<daw_engine::driver::JackRoute>,
    },
    EngineProcess(studio_capture_process::ProcessCapture),
    #[cfg(test)]
    Test,
    #[cfg(test)]
    TestJack {
        route: Mutex<Option<daw_engine::driver::JackRoute>>,
    },
    #[cfg(test)]
    #[allow(dead_code)]
    TestBackendCallback(DelayedBackendStream),
}

#[cfg(test)]
pub(super) struct DelayedBackendStream {
    pub(super) entered: Arc<AtomicBool>,
    pub(super) dropped: Arc<AtomicBool>,
    pub(super) release: Arc<(Mutex<bool>, std::sync::Condvar)>,
}

#[cfg(test)]
impl Drop for DelayedBackendStream {
    fn drop(&mut self) {
        self.entered.store(true, Ordering::Release);
        let (lock, cvar) = &*self.release;
        let mut released = lock.lock().unwrap_or_else(|error| error.into_inner());
        while !*released {
            released = cvar
                .wait(released)
                .unwrap_or_else(|error| error.into_inner());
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

    /// Whether this input has an ALSA card open itself.
    pub(super) fn holds_alsa(&self) -> bool {
        match self {
            Self::Alsa { .. } => true,
            Self::EngineProcess(capture) => capture.alsa,
            _ => false,
        }
    }

    pub(super) fn jack_route(&self) -> Option<daw_engine::driver::JackRoute> {
        match self {
            Self::Jack { route, .. } => route.clone(),
            Self::EngineProcess(capture) => capture.route.clone(),
            #[cfg(test)]
            Self::TestJack { route } => route
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone(),
            _ => None,
        }
    }

    pub(super) fn restore_jack_route(
        &self,
        previous: Option<&daw_engine::driver::JackRoute>,
    ) -> Result<(), String> {
        if let Some(previous) = previous {
            #[cfg(test)]
            match self {
                Self::Test | Self::TestBackendCallback(_) => {
                    let _ = previous;
                    return Ok(());
                }
                Self::TestJack { route } => {
                    TEST_JACK_RESTORE_EVENTS
                        .with(|events| events.borrow_mut().push(previous.peer_channels()));
                    if let Some(error) =
                        TEST_JACK_RESTORE_ERROR.with(|slot| slot.borrow_mut().take())
                    {
                        return Err(error);
                    }
                    *route.lock().unwrap_or_else(|error| error.into_inner()) =
                        Some(daw_engine::driver::JackRoute::from_channel_peers(
                            &previous.peer_channels(),
                        ));
                    return Ok(());
                }
                _ => {}
            }
            let current = self
                .jack_route()
                .ok_or("cannot reopen the previous jack capture route")?;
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

pub(super) struct PulseCaptureStream {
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

pub(super) struct TimedInputGate {
    pub(super) telemetry: Arc<EngineTelemetry>,
    pub(super) rate: u32,
    pub(super) limit: u64,
    pub(super) offset: Option<i64>,
}

pub(super) struct TimedHardwareInput<'a> {
    pub(super) clock: &'a CaptureClock,
    pub(super) source: &'a CaptureSource,
    pub(super) channels: InputChannelMap,
    channel_maps: Vec<InputChannelMap>,
    pub(super) gate_offset: std::sync::OnceLock<Option<i64>>,
}

const CALIBRATION_CONFLICT: &str = "armed tracks have different applicable input calibration offsets for this output route. disarm all but one track, use matching channel maps, or clear that route calibration.";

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
        Err(CALIBRATION_CONFLICT.into())
    } else {
        Ok(primary)
    }
}

impl TimedHardwareInput<'_> {
    pub(super) fn validate_calibration(
        &self,
        studio: &Studio,
        driver: &AudioDriver,
    ) -> Result<(), String> {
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

    pub(super) fn gate_offset(&self) -> Option<i64> {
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

pub(super) struct CaptureClock {
    pub(super) live_origin_ns: u64,
    pub(super) timed_gate: std::sync::OnceLock<TimedInputGate>,
    pub(super) timed_first_offset: AtomicU64,
    pub(super) timed_finished: AtomicBool,
    pub(super) origin: std::time::Instant,
    /// Intentional stream teardown suppresses error callbacks caused by
    /// closing the backend stream after the take endpoint is latched.
    pub(super) teardown: AtomicBool,
    pub(super) armed_ns: AtomicU64,
    pub(super) first_capture: AtomicU64,
    pub(super) first_callback: AtomicU64,
    pub(super) input_age_ns: AtomicU64,
    pub(super) xruns: AtomicU64,
    pub(super) failed: AtomicBool,
    pub(super) last_buffer_ns: AtomicU64,
    /// How long the sound server can keep sound for us before it drops some.
    pub(super) queue_ns: AtomicU64,
    pub(super) arrival: SoundArrival,
    /// Before the first buffer, measure a stall from readiness, not from
    /// the beginning of a potentially slow sound-server handoff.
    pub(super) ready_at: std::sync::OnceLock<Instant>,
    pub(super) meter_peak: AtomicU32,
    /// Single atomic linearization word: low 63 bits are frames committed to
    /// every lane, high bit freezes the take at Stop or a capture fault.
    pub(super) accepted_frames: AtomicU64,
    /// Capture sample rate used for sample-accurate boundary slicing.
    pub(super) sample_rate: u32,
    /// Unique capture generation; late finalization or arm messages must
    /// match the take that owns this shared clock.
    pub(super) generation: u64,
    /// Shared end frame for every lane, fixed once `accepted_frames` stops.
    pub(super) end_frame: AtomicU64,
    /// First shared-delivery failure (ring overflow or backend input
    /// discontinuity). Once set, every lane stops at the same prefix.
    pub(super) group_fault: AtomicBool,
    pub(super) fault_cause: AtomicU32,
    pub(super) fault_frame: AtomicU64,
    pub(super) fault_track: AtomicU64,
    /// Channels of the widest file being written; zero before a writer starts.
    pub(super) widest_lane: AtomicU32,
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
            queue_ns: AtomicU64::new(u64::MAX),
            arrival: SoundArrival::default(),
            ready_at: std::sync::OnceLock::new(),
            meter_peak: AtomicU32::new(0),
            accepted_frames: AtomicU64::new(0),
            sample_rate: 48_000,
            generation: 0,
            end_frame: AtomicU64::new(u64::MAX),
            group_fault: AtomicBool::new(false),
            fault_cause: AtomicU32::new(CAPTURE_FAULT_NONE),
            fault_frame: AtomicU64::new(u64::MAX),
            fault_track: AtomicU64::new(u64::MAX),
            widest_lane: AtomicU32::new(0),
        }
    }
}

static CAPTURE_GENERATION: AtomicU64 = AtomicU64::new(1);

fn next_capture_generation() -> u64 {
    CAPTURE_GENERATION.fetch_add(1, Ordering::Relaxed)
}

impl CaptureClock {
    pub(super) fn elapsed_ns(&self) -> u64 {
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
            debug_assert_eq!(
                next & CAPTURE_STOPPED_BIT,
                0,
                "capture frame count overflow"
            );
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
                    self.end_frame
                        .store(state & CAPTURE_FRAME_MASK, Ordering::Release);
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

    pub(super) fn fault_kind(&self) -> Option<CaptureFaultKind> {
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

    pub(super) fn fault_metrics(&self) -> Option<CaptureFaultMetrics> {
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

    /// Called before a buffer is recorded. Returns when it would have come if
    /// nothing had held it up. Once sound is as late as the sound server's
    /// queue is long, the server may have dropped some without saying so, and
    /// what follows would play early. The take ends with what came before.
    fn note_delivery(&self, callback_ns: u64, frames: usize) -> u64 {
        let queue_ns = self.queue_ns.load(Ordering::Relaxed);
        if queue_ns == u64::MAX {
            return callback_ns;
        }
        let length_ns = frames as u64 * 1_000_000_000 / u64::from(self.sample_rate.max(1));
        let delivery = self.arrival.note(callback_ns, length_ns);
        if delivery.late_ns >= queue_ns / 4 * 3 && self.committed_frames() > 0 {
            self.latch_fault(0, CAPTURE_FAULT_DISCONTINUITY);
        }
        delivery.placed_ns
    }

    /// Device-loss or backend failure callback. Errors after intentional
    /// stream teardown are ignored; a genuine pre-teardown failure latches
    /// the committed common prefix independently of UI polling order.
    pub(super) fn note_device_failure(&self) {
        if !self.teardown.load(Ordering::Acquire) {
            self.note_engine_loss();
        }
    }

    /// Unlike a backend disconnect on close, losing the process can interrupt
    /// the delivery of a committed frame even after Stop froze the endpoint.
    pub(super) fn note_engine_loss(&self) {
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
pub(super) enum InputChannelMap {
    Mono(usize),
    Stereo(usize),
}

impl Default for InputChannelMap {
    fn default() -> Self {
        Self::Stereo(0)
    }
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
    pub(super) fn legacy(self) -> Option<RecordInputChannels> {
        match self {
            Self::Mono(0) => Some(RecordInputChannels::Mono1),
            Self::Mono(1) => Some(RecordInputChannels::Mono2),
            Self::Stereo(0) => Some(RecordInputChannels::Stereo),
            _ => None,
        }
    }

    pub(super) fn options(channels: usize) -> impl Iterator<Item = Self> {
        (0..channels)
            .map(Self::Mono)
            .chain((0..channels / 2).map(|pair| Self::Stereo(pair * 2)))
    }

    pub(super) fn for_source(self, channels: usize) -> Self {
        if self == Self::Stereo(0) && channels == 1 {
            Self::Mono(0)
        } else {
            self
        }
    }

    pub(super) fn supported_by(self, channels: usize) -> bool {
        match self {
            Self::Mono(first) => first < channels,
            Self::Stereo(first) => first + 1 < channels,
        }
    }

    fn wav_channels(self) -> u16 {
        match self {
            Self::Mono(_) => 1,
            Self::Stereo(_) => 2,
        }
    }

    pub(super) fn label(self) -> String {
        match self {
            Self::Mono(first) => format!("input {} (mono)", first + 1),
            Self::Stereo(first) => format!("stereo {}–{}", first + 1, first + 2),
        }
    }

    pub(super) fn menu_label(self) -> String {
        let label = self.label();
        if self.legacy().is_some() {
            label
        } else {
            format!("{label} (session only)")
        }
    }

    pub(super) fn byte_offsets(self) -> [usize; 2] {
        match self {
            Self::Mono(first) => [first * 4; 2],
            Self::Stereo(first) => [first * 4, (first + 1) * 4],
        }
    }
}

pub(super) struct CaptureSink {
    pub(super) timed_next_frame: Option<i64>,
    pub(super) physical_channels: usize,
    pub(super) selected_channels: [usize; 2],
    pub(super) producer: rtrb::Producer<StereoFrame>,
    /// Legacy counter kept for existing sink fixture literals; contiguous
    /// prefix faults now stop capture without dropping middle frames.
    #[allow(dead_code)]
    pub(super) dropped: Arc<AtomicU64>,
    pub(super) monitor: Arc<RecordingMonitor>,
    pub(super) clock: Arc<CaptureClock>,
    pub(super) done: std::sync::mpsc::SyncSender<()>,
}

impl Drop for CaptureSink {
    fn drop(&mut self) {
        let _ = self.done.try_send(());
    }
}

/// Per-lane bounded sink fed by one shared hardware capture callback.
pub(super) struct FanoutLane {
    pub(super) track_id: u64,
    pub(super) selected_channels: [usize; 2],
    pub(super) producer: rtrb::Producer<StereoFrame>,
    pub(super) monitor: Arc<RecordingMonitor>,
    pub(super) peak: Arc<AtomicU32>,
}

pub(super) struct CaptureFanoutSink {
    pub(super) timed_next_frame: Option<i64>,
    pub(super) physical_channels: usize,
    pub(super) lanes: Vec<FanoutLane>,
    pub(super) clock: Arc<CaptureClock>,
    pub(super) done: std::sync::mpsc::SyncSender<()>,
}

impl Drop for CaptureFanoutSink {
    fn drop(&mut self) {
        let _ = self.done.try_send(());
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CaptureHookPoint {
    FrameCommitted { frame: usize },
    LaneDelivered { frame: usize },
}

#[cfg(test)]
pub(super) type TestCaptureHook = Box<dyn FnMut(CaptureHookPoint)>;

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

pub(super) struct CaptureWindow {
    pub(super) recording: bool,
    pub(super) slice: std::ops::Range<usize>,
    pub(super) timed_finished: bool,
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
        let position = timed_next_frame.or_else(|| {
            input_frame_from_record_start(&gate.telemetry, stamp, gate.rate, gate.offset)
        });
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
            clock
                .first_capture
                .store(first_capture_ns, Ordering::Release);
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
    StereoFrame {
        left: read(left),
        right: read(right),
    }
}

pub(super) trait CaptureSinkCore: Send + 'static {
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
        let recorded_ns = self.clock.note_delivery(callback_ns, len);
        self.monitor.note_input_buffer(len);
        let window = capture_window(&self.clock, &mut self.timed_next_frame, len, recorded_ns);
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
                    self.clock
                        .latch_group_fault(0, self.clock.committed_frames());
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
        self.clock
            .meter_peak
            .store(peak.to_bits(), Ordering::Relaxed);
        self.clock
            .last_buffer_ns
            .store(callback_ns, Ordering::Release);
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
        let recorded_ns = self.clock.note_delivery(callback_ns, len);
        let window = capture_window(&self.clock, &mut self.timed_next_frame, len, recorded_ns);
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
                let _ = lane.peak.fetch_max(lane_peak.to_bits(), Ordering::Relaxed);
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
        self.clock
            .meter_peak
            .store(peak.to_bits(), Ordering::Relaxed);
        self.clock
            .last_buffer_ns
            .store(callback_ns, Ordering::Release);
    }
}

fn update_capture_latency(
    stream: &pulseaudio::RecordStream,
    clock: &CaptureClock,
) -> Result<(), pulseaudio::ClientError> {
    let timing = block_on(stream.timing_info())?;
    let bytes = timing
        .write_offset
        .saturating_sub(timing.read_offset)
        .max(0) as usize;
    // A longer queue is a hold-up on our side, not how old new sound is.
    let fragment = stream.buffer_attr().fragment_size as usize;
    if bytes > fragment && clock.input_age_ns.load(Ordering::Relaxed) != 0 {
        return Ok(());
    }
    let bytes = bytes.min(fragment);
    let input_age = Duration::from_micros(timing.source_usec)
        .saturating_add(stream.sample_spec().bytes_to_duration(bytes));
    clock.input_age_ns.store(
        input_age.as_nanos().min(u64::MAX as u128) as u64,
        Ordering::Relaxed,
    );
    Ok(())
}

/// The protocol crate looks under `$HOME/.config` and ignores `XDG_CONFIG_HOME`,
/// where libpulse and the server keep the cookie when it is set. Only look there
/// when the crate finds nothing: the crate sends the cookie without socket
/// credentials, so a wrong file must never replace one that already connects.
fn with_xdg_pulse_cookie(
    found: Option<PathBuf>,
    config_home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    found.or_else(|| {
        let path = PathBuf::from(config_home?).join("pulse/cookie");
        (path.is_absolute() && path.exists()).then_some(path)
    })
}

fn pulse_cookie_path() -> Option<PathBuf> {
    with_xdg_pulse_cookie(
        pulseaudio::cookie_path_from_env(),
        std::env::var_os("XDG_CONFIG_HOME"),
    )
}

/// What Rusty asks PulseAudio for when it opens an input.
pub(super) fn pinned_record_params(
    source: u32,
    channel_map: pulse::ChannelMap,
    sample_spec: pulse::SampleSpec,
) -> pulse::RecordStreamParams {
    // Preserve the source's physical channel order and the bounded
    // fragment request that avoids stale PulseAudio pre-roll. The queue
    // behind it keeps the server's maximum: the server drops what does not
    // fit without telling anyone.
    let fragment_bytes = CAPTURE_FRAGMENT_FRAMES * u32::from(sample_spec.channels) * 4;
    pulse::RecordStreamParams {
        sample_spec,
        channel_map,
        source_index: Some(source),
        buffer_attr: pulse::stream::BufferAttr {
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
    }
}

pub(super) fn open_pinned_capture<S>(
    source_id: &cpal::DeviceId,
    rate: u32,
    sink: S,
    callback_done: std::sync::mpsc::Receiver<()>,
) -> Result<(PinnedCaptureStream, CaptureReady), String>
where
    S: CaptureSinkCore + pulseaudio::RecordSink,
{
    let source_name = std::ffi::CString::new(source_id.id()).map_err(|e| e.to_string())?;
    let server =
        pulseaudio::socket_path_from_env().ok_or("pulseaudio capture server unavailable")?;
    let socket =
        UnixStream::connect(server).map_err(|e| format!("connect recording input: {e}"))?;
    socket
        .set_read_timeout(Some(CAPTURE_OPEN_TIMEOUT))
        .map_err(|e| e.to_string())?;
    socket
        .set_write_timeout(Some(CAPTURE_OPEN_TIMEOUT))
        .map_err(|e| e.to_string())?;
    let connection = socket.try_clone().map_err(|e| e.to_string())?;
    let handle = PinnedCaptureStream::Pulse {
        _stream: PulseCaptureStream {
            socket,
            callback_done,
            shutdown_started: false,
            callback_retired: false,
        },
    };
    let cookie = pulse_cookie_path().and_then(|path| fs::read(path).ok());
    let clock = Arc::clone(sink.clock());
    let channels = sink.physical_channels() as u8;
    let (ready, ready_rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("rustie-input-clock".into())
        .spawn(move || {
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
                let spec = pulse::SampleSpec {
                    format: pulse::SampleFormat::Float32Le,
                    channels,
                    sample_rate: rate,
                };
                let params = pinned_record_params(source.index, source.channel_map, spec);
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
                clock.queue_ns.store(
                    spec.bytes_to_duration(stream.buffer_attr().max_length as usize)
                        .as_nanos()
                        .min(u64::MAX as u128) as u64,
                    Ordering::Relaxed,
                );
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
        })
        .map_err(|e| format!("start recording clock: {e}"))?;
    Ok((
        handle,
        CaptureReady {
            channel: ready_rx,
            deadline: Instant::now() + CAPTURE_OPEN_TIMEOUT,
        },
    ))
}

/// Give a direct ALSA input the priority the output has. Its hardware buffer
/// holds a few milliseconds, and one late read ends the take. Runs on its own
/// thread because the RealtimeKit fallback waits on D-Bus.
fn promote_capture_thread(thread_id: Arc<std::sync::atomic::AtomicI32>) {
    use daw_engine::realtime;
    let _ = std::thread::Builder::new()
        .name("rusty-input-priority".into())
        .spawn(move || {
            let deadline = Instant::now() + CAPTURE_OPEN_TIMEOUT;
            while Instant::now() < deadline {
                // The stream owns the other reference: once it closes, the id
                // could already belong to another thread.
                if Arc::strong_count(&thread_id) == 1 {
                    return;
                }
                let tid = thread_id.load(Ordering::Acquire);
                if tid > 0 {
                    let status =
                        realtime::request_realtime_for_tid(tid, realtime::DEFAULT_RT_PRIORITY);
                    if let realtime::PriorityStatus::NotGranted(reason) = status {
                        eprintln!("Rusty input thread stays at normal priority: {reason}");
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
}

// The ALSA default PCM can be pinned to a hardware device in the user's
// ALSA configuration. CPAL negotiates this stream without a sound server.
pub(super) fn open_cpal_capture<S>(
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
    let before = graph
        .as_ref()
        .map(|graph| graph.stream_clients(std::process::id(), true));
    let expected_ports = graph.as_ref().and_then(|graph| graph.system_ports(true));
    // Before the width queries below, which open the PCM.
    let card = daw_engine::alsa_reserve::reserve(id).map_err(|refusal| refusal.to_string())?;
    let device = daw_engine::driver::direct_input_device(id)
        .ok_or_else(|| format!("the selected input {id} is unavailable"))?;
    let opened = device.id().map_err(|error| error.to_string())?;
    let minimum = sink.minimum_channels();
    let channels = if jack {
        let width = expected_ports
            .as_ref()
            .filter(|ports| !ports.is_empty())
            .map_or(2, Vec::len);
        if width < minimum {
            return Err(format!(
                "the selected jack input needs {minimum} channels, but only {width} remain"
            ));
        }
        width
    } else {
        // A plug PCM can accept several channel counts. Request stereo for
        // the legacy first pair and the smallest real width for higher inputs.
        let preferred = minimum.max(sink.physical_channels().min(2));
        let width_limit = daw_engine::driver::alsa_input_channels(id, rate);
        if minimum > width_limit.unwrap_or(2) {
            return Err(format!(
                "the selected input {id} no longer has physical channel {minimum}"
            ));
        }
        device
            .supported_input_configs()
            .map_err(|error| format!("query {id}: {error}"))?
            .filter(|config| {
                config.sample_format() == cpal::SampleFormat::F32
                    && (config.min_sample_rate()..=config.max_sample_rate()).contains(&rate)
            })
            .map(|config| usize::from(config.channels()))
            .filter(|&count| count >= minimum && width_limit.is_none_or(|limit| count <= limit))
            .min_by_key(|&count| (count < preferred, count))
            .ok_or_else(|| {
                format!(
                    "the selected input {id} no longer supports the requested channels at {rate} Hz"
                )
            })?
    };
    sink.set_physical_channels(channels);
    let config = cpal::StreamConfig {
        channels: u16::try_from(channels).map_err(|error| error.to_string())?,
        sample_rate: rate,
        buffer_size: if jack {
            cpal::BufferSize::Default
        } else {
            cpal::BufferSize::Fixed(buffer_frames)
        },
    };
    let clock = Arc::clone(sink.clock());
    let thread_id = Arc::new(std::sync::atomic::AtomicI32::new(0));
    let callback_thread = Arc::clone(&thread_id);
    let stream = device
        .build_input_stream_raw(
            config,
            cpal::SampleFormat::F32,
            move |data, info| {
                // One nonblocking gettid call per stream.
                if callback_thread.load(Ordering::Relaxed) == 0 {
                    callback_thread.store(
                        daw_engine::realtime::current_kernel_tid(),
                        Ordering::Release,
                    );
                }
                let timestamp = info.timestamp();
                let age = timestamp
                    .callback
                    .saturating_duration_since(timestamp.capture);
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
        )
        .map_err(|e| format!("open {id}: {e}"))?;
    stream.play().map_err(|e| format!("start {id}: {e}"))?;
    if !jack {
        // JACK schedules its own callback.
        promote_capture_thread(thread_id);
    }
    if !daw_engine::driver::opened_device_matches(&opened, id) {
        return Err(format!("the selected input changed while opening {id}"));
    }
    Ok(if jack {
        let route = before.as_ref().and_then(|before| {
            daw_engine::driver::JackRoute::opened(before, true, usize::from(config.channels))
        });
        if let Some(expected) = &expected_ports
            && !expected.is_empty()
            && !route
                .as_ref()
                .is_some_and(|route| route.matches_system_ports(expected))
        {
            return Err(
                "the jack capture ports changed or did not match their channel numbers".into(),
            );
        }
        PinnedCaptureStream::Jack {
            _stream: stream,
            route,
        }
    } else {
        PinnedCaptureStream::Alsa {
            _stream: stream,
            _card: card,
        }
    })
}

pub(super) struct CaptureReady {
    pub(super) channel: std::sync::mpsc::Receiver<Result<(), String>>,
    pub(super) deadline: Instant,
}

/// Open an input where the sound card is: in the audio engine process if there
/// is one. `sink` and all it holds must have been built in shared memory.
fn open_capture<S>(
    source: &CaptureSource,
    rate: u32,
    buffer_frames: u32,
    sink: S,
    callback_done: std::sync::mpsc::Receiver<()>,
    process: Option<Arc<daw_engine::process::EngineProcess>>,
) -> Result<(PinnedCaptureStream, Option<CaptureReady>), String>
where
    S: CaptureSinkCore + pulseaudio::RecordSink,
{
    if let Some(process) = process {
        let (capture, ready) =
            studio_capture_process::open(&process, &source.id, rate, buffer_frames, sink)?;
        return Ok((PinnedCaptureStream::EngineProcess(capture), ready));
    }
    match source.id.host() {
        cpal::HostId::Alsa | cpal::HostId::Jack => {
            let stream = open_cpal_capture(&source.id, sink, rate, buffer_frames)?;
            Ok((stream, None))
        }
        _ => {
            let (stream, ready) = open_pinned_capture(&source.id, rate, sink, callback_done)?;
            Ok((stream, Some(ready)))
        }
    }
}

pub(super) struct CaptureInput {
    pub(super) stream: PinnedCaptureStream,
    pub(super) ready: Option<CaptureReady>,
    pub(super) consumer: rtrb::Consumer<StereoFrame>,
    pub(super) dropped: Arc<AtomicU64>,
    pub(super) clock: Arc<CaptureClock>,
}

impl CaptureInput {
    pub(super) fn open(
        source: &CaptureSource,
        channels: InputChannelMap,
        rate: u32,
        buffer_frames: u32,
        monitor: Arc<RecordingMonitor>,
    ) -> Result<Self, String> {
        Self::open_with(
            source,
            channels,
            rate,
            buffer_frames,
            monitor,
            daw_engine::process::engine,
        )
    }

    pub(super) fn open_with(
        source: &CaptureSource,
        channels: InputChannelMap,
        rate: u32,
        buffer_frames: u32,
        monitor: Arc<RecordingMonitor>,
        engine: impl FnOnce() -> Result<Option<Arc<daw_engine::process::EngineProcess>>, String>,
    ) -> Result<Self, String> {
        if !channels.supported_by(source.channels) {
            return Err(format!(
                "{} is unavailable on {}",
                channels.label(),
                source.label
            ));
        }
        // The callback of the audio engine process fills this.
        let _shared = daw_engine::process::shared_scope();
        let (producer, consumer) =
            rtrb::RingBuffer::<StereoFrame>::new(rate as usize * TAKE_BUFFER_SECONDS);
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
        let (stream, ready) =
            open_capture(source, rate, buffer_frames, sink, callback_done, engine()?)?;
        clock.input_opened(ready.is_none());
        Ok(Self {
            stream,
            ready,
            consumer,
            dropped,
            clock,
        })
    }

    pub(super) fn poll_ready(&mut self) -> Result<bool, String> {
        poll_capture_ready(&mut self.ready, &self.clock)
    }

    pub(super) fn wait_ready(&mut self) -> Result<(), String> {
        wait_capture_ready(&mut self.ready, &self.clock)
    }

    pub(super) fn prepare_take(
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
            partial_path(path),
            self.consumer,
            move || writer_stop.load(Ordering::Acquire),
            rate,
            channels.wav_channels(),
            Arc::clone(&preview),
            Some(Arc::clone(&self.clock)),
            passes,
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

pub(super) struct CaptureSession {
    pub(super) stream: PinnedCaptureStream,
    pub(super) stopped: Arc<AtomicBool>,
    pub(super) writer: std::thread::JoinHandle<Result<FinalizedRecording, String>>,
    pub(super) dropped: Arc<AtomicU64>,
    pub(super) clock: Arc<CaptureClock>,
    pub(super) preview: Arc<CapturePreview>,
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

impl CaptureClock {
    fn input_opened(&self, synchronous: bool) {
        if synchronous {
            self.ready_at.get_or_init(Instant::now);
        }
    }
}

#[cfg(test)]
#[test]
fn a_slow_engine_handoff_is_not_a_stall_before_the_first_input_buffer() {
    let slow = || CaptureClock {
        origin: Instant::now() - CAPTURE_OPEN_TIMEOUT - Duration::from_secs(1),
        ..Default::default()
    };
    let clock = slow();
    let mut synchronous = None;
    clock.input_opened(synchronous.is_none());
    assert!(poll_capture_ready(&mut synchronous, &clock).unwrap());
    wait_capture_ready(&mut synchronous, &clock).unwrap();
    for wait in [true, false] {
        let clock = slow();
        let (sender, channel) = std::sync::mpsc::sync_channel(1);
        let mut ready = Some(CaptureReady {
            channel,
            deadline: Instant::now() + Duration::from_secs(5),
        });
        assert!(!poll_capture_ready(&mut ready, &clock).unwrap());
        sender.send(Ok(())).unwrap();
        if wait {
            wait_capture_ready(&mut ready, &clock).unwrap();
        }
        assert!(poll_capture_ready(&mut ready, &clock).unwrap());
        assert!(ready.is_none());
    }
}

fn poll_capture_ready(
    ready: &mut Option<CaptureReady>,
    clock: &CaptureClock,
) -> Result<bool, String> {
    if let Some(waiting) = ready {
        match waiting.channel.try_recv() {
            Ok(result) => {
                result?;
                clock.ready_at.get_or_init(Instant::now);
                *ready = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty)
                if Instant::now() < waiting.deadline && !clock.failed.load(Ordering::Acquire) =>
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
        clock
            .ready_at
            .get()
            .unwrap_or(&clock.origin)
            .elapsed()
            .as_nanos() as u64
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
    if let Some(waiting) = ready.take() {
        waiting
            .channel
            .recv_timeout(waiting.deadline.saturating_duration_since(Instant::now()))
            .map_err(|error| format!("wait for recording input: {error}"))??;
        clock.ready_at.get_or_init(Instant::now);
    }
    poll_capture_ready(ready, clock).map(|_| ())
}

pub(super) struct FanoutLaneConsumer {
    pub(super) track_id: u64,
    pub(super) channels: InputChannelMap,
    pub(super) consumer: rtrb::Consumer<StereoFrame>,
    pub(super) dropped: Arc<AtomicU64>,
    pub(super) peak: Arc<AtomicU32>,
}

/// One multichannel hardware stream feeding independent bounded sinks.
pub(super) struct FanoutCaptureInput {
    pub(super) stream: Option<PinnedCaptureStream>,
    pub(super) ready: Option<CaptureReady>,
    pub(super) lanes: Vec<FanoutLaneConsumer>,
    pub(super) clock: Arc<CaptureClock>,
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
    pub(super) static TEST_TRANSPORT_ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_TRANSPORT_STARTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static TEST_EVENTS: std::cell::RefCell<Vec<&'static str>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn test_event(label: &'static str) {
    TEST_EVENTS.with(|events| events.borrow_mut().push(label));
}

impl FanoutCaptureInput {
    pub(super) fn open(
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
                return Err(format!(
                    "{} is unavailable on {}",
                    channels.label(),
                    source.label
                ));
            }
        }
        // The callback of the audio engine process fills all lanes.
        let _shared = daw_engine::process::shared_scope();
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
        let ring_frames = rate as usize * TAKE_BUFFER_SECONDS;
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
        let (stream, ready) = open_capture(
            source,
            rate,
            buffer_frames,
            sink,
            callback_done,
            daw_engine::process::engine()?,
        )?;
        clock.input_opened(ready.is_none());
        Ok(Self {
            stream: Some(stream),
            ready,
            lanes: consumers,
            clock,
        })
    }

    pub(super) fn wait_ready(&mut self) -> Result<(), String> {
        wait_capture_ready(&mut self.ready, &self.clock)
    }

    pub(super) fn restore_jack_route(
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

    pub(super) fn jack_route(&self) -> Option<daw_engine::driver::JackRoute> {
        self.stream.as_ref()?.jack_route()
    }

    fn prepare_takes(self, paths: &[PathBuf], rate: u32) -> Result<PreparedGroupCapture, String> {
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

pub(super) struct PreparedGroupLane {
    pub(super) track_id: u64,
    pub(super) path: PathBuf,
    pub(super) worker: std::thread::JoinHandle<Result<FinalizedRecording, String>>,
    pub(super) dropped: Arc<AtomicU64>,
    pub(super) peak: Arc<AtomicU32>,
    pub(super) preview: Arc<CapturePreview>,
}

pub(super) struct PreparedGroupCapture {
    pub(super) stream: Option<PinnedCaptureStream>,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) clock: Arc<CaptureClock>,
    pub(super) lanes: Vec<PreparedGroupLane>,
}

pub(super) struct CaptureTargetPlan {
    pub(super) track_id: u64,
    pub(super) source: CaptureSource,
    pub(super) channels: InputChannelMap,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RecordDispatch {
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
pub(super) fn armed_audio_track_ids(project: &Project) -> Vec<u64> {
    audio_targets(project, None)
}

/// The armed audio tracks and `extra`, in project order.
fn audio_targets(project: &Project, extra: Option<u64>) -> Vec<u64> {
    project
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Audio && (track.armed || extra == Some(track.id)))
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

pub(super) fn arm_capture(clock: &CaptureClock) -> u64 {
    let armed_ns = clock.elapsed_ns();
    clock.armed_ns.store(armed_ns, Ordering::Release);
    armed_ns
}

/// Takes are written under a `.partial` suffix and only renamed after the WAV
/// header has been finalized. A crash, full disk or writer error therefore
/// leaves a clearly unfinished file instead of a plausible complete take.
pub(super) fn partial_path(path: &Path) -> PathBuf {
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
        libc::renameat2(
            libc::AT_FDCWD,
            partial.as_ptr(),
            libc::AT_FDCWD,
            destination.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if status != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn publish_take(
    partial: &Path,
    final_path: &Path,
    rename: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    match rename(partial, final_path) {
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP)
            ) =>
        {
            // Some filesystems reject RENAME_NOREPLACE. A link publishes the
            // finished inode atomically and still refuses an occupied name.
            let original = fs::symlink_metadata(partial)?;
            if !original.is_file() {
                return Err(std::io::Error::other(
                    "the partial take is no longer a regular file",
                ));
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
                eprintln!(
                    "Published the take at {} but could not remove {}: {error}",
                    final_path.display(),
                    partial.display()
                );
            }
            Ok(())
        }
        outcome => outcome,
    }
}

pub(super) fn finalize_take(partial: &Path, final_path: &Path) -> Result<(), String> {
    publish_take(partial, final_path, rename_take_noreplace).map_err(|error| {
        format!(
            "recording finished but could not be published ({} → {}): {error}",
            partial.display(),
            final_path.display()
        )
    })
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
pub(super) struct CaptureSource {
    pub(super) id: cpal::DeviceId,
    pub(super) label: String,
    pub(super) channels: usize,
}

pub(super) const ALSA_DEFAULT_INPUT: &str = "alsa:default";
pub(super) const JACK_DEFAULT_INPUT: &str = "jack:input";

impl CaptureSource {
    pub(super) fn saved_id(&self) -> std::borrow::Cow<'_, str> {
        match self.id.host() {
            cpal::HostId::Alsa if self.id.id() == "default" => ALSA_DEFAULT_INPUT.into(),
            cpal::HostId::Alsa => self.id.to_string().into(),
            cpal::HostId::Jack => JACK_DEFAULT_INPUT.into(),
            _ => self.id.id().into(),
        }
    }
}

fn capture_sources_for_backend(
    backend: Backend,
    pulse: Result<Vec<CaptureSource>, String>,
) -> Result<Vec<CaptureSource>, String> {
    if backend != Backend::Alsa {
        return pulse;
    }
    let mut sources = pulse.unwrap_or_default();
    sources.push(CaptureSource {
        id: cpal::DeviceId::new(cpal::HostId::Alsa, "default"),
        label: "ALSA default PCM (stereo)".into(),
        channels: 2,
    });
    Ok(sources)
}

pub(super) fn is_physical_capture_source(id: &str, label: &str) -> bool {
    // PulseAudio source names ending in ".monitor" belong to sinks. The label
    // is user-facing and may be renamed or localized.
    !id.ends_with(".monitor") && !label.to_ascii_lowercase().starts_with("monitor of ")
}

pub(super) fn select_capture_source<'a>(
    requested: Option<&cpal::DeviceId>,
    sources: &'a [CaptureSource],
) -> Result<&'a CaptureSource, String> {
    if let Some(id) = requested {
        return sources
            .iter()
            .find(|source| source.id == *id)
            .ok_or_else(|| {
                "the selected recording device is unavailable. choose a new input in devices."
                    .into()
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

pub(super) fn select_track_capture_source<'a>(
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
        }).ok_or_else(|| match legacy_label {
            Some(label) => format!("the selected recording device is unavailable. reconnect {label}, or choose another input."),
            None => "the selected recording device is unavailable. choose a new input in devices.".into(),
        });
    }
    let Some(label) = legacy_label else {
        return select_capture_source(None, sources);
    };
    let mut matches = sources.iter().filter(|source| {
        source.label == label
            || (source.saved_id() == JACK_DEFAULT_INPUT && label == "JACK capture (stereo)")
    });
    match (matches.next(), matches.next()) {
        (Some(source), None) => Ok(source),
        _ => Err(
            "the saved recording label is missing or ambiguous. choose its input in devices."
                .into(),
        ),
    }
}

pub(super) enum TrackInputStatus<'a> {
    Selected,
    Opening,
    Ready { peak: f32 },
    Unavailable(&'a str),
}

pub(super) struct InputProbe {
    pub(super) source_id: cpal::DeviceId,
    pub(super) channels: InputChannelMap,
    pub(super) rate: u32,
    pub(super) input: Result<CaptureInput, String>,
    pub(super) attempted_at: Instant,
}

impl InputProbe {
    pub(super) fn matches(
        &self,
        source: &CaptureSource,
        channels: InputChannelMap,
        rate: u32,
    ) -> bool {
        self.source_id == source.id && self.channels == channels && self.rate == rate
    }
}

pub(super) fn jack_capture_source(physical_channels: usize) -> CaptureSource {
    CaptureSource {
        id: cpal::DeviceId::new(cpal::HostId::Jack, "input"),
        label: if physical_channels == 2 {
            "JACK capture (stereo)"
        } else {
            "JACK capture"
        }
        .into(),
        // Retain a stereo manual patch point on unnumbered or empty graphs.
        channels: if physical_channels == 0 {
            2
        } else {
            physical_channels
        },
    }
}

/// One direct input for the list. `may_open` is the rule for its card, and
/// `width` opens the PCM to count its channels.
pub(super) fn alsa_capture_source<C, E>(
    device: daw_engine::driver::DeviceChoice,
    may_open: impl FnOnce(&cpal::DeviceId) -> Result<C, E>,
    width: impl FnOnce(&cpal::DeviceId) -> Option<usize>,
) -> CaptureSource {
    // What `may_open` returns holds the card while it is counted. A card
    // that is left alone is not opened at all.
    let card = may_open(&device.id).ok();
    CaptureSource {
        label: format!("ALSA · {}", device.label),
        channels: card
            .and_then(|_card| width(&device.id))
            .or_else(|| daw_engine::alsa_reserve::declared_capture_channels(&device.id))
            .unwrap_or(2),
        id: device.id,
    }
}

impl Studio {
    pub(super) fn discover_capture_devices(
        backend: Backend,
        rate: u32,
    ) -> Result<Vec<CaptureSource>, String> {
        if backend == Backend::Jack {
            let graph = daw_engine::driver::JackGraph::open()
                .ok_or("jack input unavailable. start the server and check its capture ports.")?;
            let channels = graph.system_ports(true).map_or(0, |ports| ports.len());
            return Ok(vec![jack_capture_source(channels)]);
        }
        let mut sources = capture_sources_for_backend(backend, Self::available_input_devices())?;
        if backend == Backend::Alsa {
            let mut cards = daw_engine::alsa_reserve::Cards::default();
            sources.extend(
                daw_engine::driver::direct_input_devices(cpal::HostId::Alsa)
                    .into_iter()
                    .filter(|device| device.id.id() != "default")
                    .map(|device| {
                        alsa_capture_source(
                            device,
                            |id| cards.reserve(id),
                            |id| daw_engine::driver::alsa_input_channels(id, rate),
                        )
                    }),
            );
            if let Some(default) = sources
                .iter_mut()
                .find(|source| source.saved_id() == ALSA_DEFAULT_INPUT)
            {
                default.channels = cards
                    .reserve(&default.id)
                    .ok()
                    .and_then(|_card| daw_engine::driver::alsa_input_channels(&default.id, rate))
                    .unwrap_or(2);
            }
        }
        Ok(sources)
    }

    pub(super) fn available_input_devices() -> Result<Vec<CaptureSource>, String> {
        let server =
            pulseaudio::socket_path_from_env().ok_or("pulseaudio server socket unavailable")?;
        let socket = UnixStream::connect(server).map_err(|err| err.to_string())?;
        socket
            .set_read_timeout(Some(CAPTURE_OPEN_TIMEOUT))
            .map_err(|err| err.to_string())?;
        socket
            .set_write_timeout(Some(CAPTURE_OPEN_TIMEOUT))
            .map_err(|err| err.to_string())?;
        let connection = socket.try_clone().map_err(|err| err.to_string())?;
        let cookie = pulse_cookie_path().and_then(|path| fs::read(path).ok());
        let sources = (|| {
            let client =
                pulseaudio::Client::new_unix(c"Rusty input discovery", connection, cookie)?;
            block_on(client.list_sources())
        })();
        // Explicitly close the socket so the client's reactor cannot outlive
        // this short-lived discovery request.
        let _ = socket.shutdown(std::net::Shutdown::Both);
        let sources = sources.map_err(|err| err.to_string())?;
        Ok(sources
            .into_iter()
            .filter_map(|source| {
                let id = source.name.to_str().ok()?;
                let label = source
                    .description
                    .as_deref()
                    .and_then(|description| description.to_str().ok())
                    .unwrap_or(id);
                (source.monitor_of_sink_index.is_none() && is_physical_capture_source(id, label))
                    .then(|| CaptureSource {
                        id: cpal::DeviceId::new(cpal::HostId::PulseAudio, id),
                        label: label.to_owned(),
                        channels: usize::from(source.sample_spec.channels),
                    })
            })
            .collect())
    }

    /// The last known inputs for the selected backend. Discovery runs on a helper thread;
    /// the UI thread only collects finished results, so opening an input
    /// drop-down or redrawing a meter never waits on the sound server.
    pub(super) fn capture_device_cache(&mut self) -> Option<&Result<Vec<CaptureSource>, String>> {
        // A take owns its input and the picker is locked, so a new list would
        // go unused; do not open devices beside a running capture.
        let recording = self.audio_capture_active() && self.capture_devices.is_some();
        if recording {
            // A list begun before the take would be old news after it.
            self.capture_refresh = None;
        }
        if self.settings.calibration_job.is_some() || recording {
            return self.capture_devices.as_ref().map(|(_, result)| result);
        }
        if let Some(receiver) = &self.capture_refresh {
            match receiver.try_recv() {
                Ok(mut result) => {
                    if let Ok(devices) = &mut result
                        && let Some((_, Ok(previous))) = &self.capture_devices
                    {
                        for source in devices.iter_mut().filter(|source| source.channels == 0) {
                            if let Some(known) = previous.iter().find(|known| known.id == source.id)
                            {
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
        let stale = self
            .capture_devices
            .as_ref()
            .is_none_or(|(checked, result)| {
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
    pub(super) fn capture_devices_now(&mut self) {
        let deadline = Instant::now() + CAPTURE_OPEN_TIMEOUT;
        while self.capture_devices.is_none() && Instant::now() < deadline {
            self.capture_device_cache();
            if self.capture_refresh.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub(super) fn track_capture_settings(
        &self,
        track_id: Option<u64>,
    ) -> Result<(&CaptureSource, InputChannelMap), String> {
        let devices = self
            .capture_devices
            .as_ref()
            .ok_or("recording inputs have not been discovered")?
            .1
            .as_ref()
            .map_err(|error| format!("cannot query recording inputs: {error}"))?;
        let track = track_id.and_then(|id| {
            self.project
                .tracks
                .iter()
                .find(|track| track.id == id && track.kind == TrackKind::Audio)
        });
        let source = select_track_capture_source(
            track.and_then(|track| track.record_input_id.as_deref()),
            track.and_then(|track| track.record_input.as_deref()),
            devices,
        )?;
        let channels = track
            .map_or(InputChannelMap::default(), |track| {
                self.live_input_channels(track)
            })
            .for_source(source.channels);
        if !channels.supported_by(source.channels) {
            return Err(format!(
                "{} is unavailable on {}",
                channels.label(),
                source.label
            ));
        }
        Ok((source, channels))
    }

    pub(super) fn track_input_status(&self, track_id: u64) -> TrackInputStatus<'_> {
        if let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            && let Some(tap) = track.input_tap
        {
            if let AudioInputTap::Track {
                track_id: source, ..
            } = tap
                && !self.project.tracks.iter().any(|track| track.id == source)
            {
                return TrackInputStatus::Unavailable("the selected source track is unavailable");
            }
            let node = if tap == AudioInputTap::Master {
                Some(MASTER_ID)
            } else {
                Self::tap_input_node(track_id).ok()
            };
            return node
                .and_then(|node| self.driver.as_ref()?.telemetry().node_peaks.peak_of(node))
                .map_or(TrackInputStatus::Selected, |peak| TrackInputStatus::Ready {
                    peak,
                });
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
        if let Some(capture) = self
            .current_audio_driver()
            .and_then(AudioDriver::pipewire_capture)
        {
            return if self
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .and_then(|track| pipewire_track_channels(&self.pipewire, track))
                .is_none()
            {
                TrackInputStatus::Unavailable(
                    "The track selects a different input from the native stereo endpoint",
                )
            } else if capture.available() {
                TrackInputStatus::Ready {
                    peak: capture.monitor().last_peak(),
                }
            } else {
                TrackInputStatus::Unavailable("The native stereo input has no capture buffers")
            };
        }
        if let Some((_, Err(error))) = &self.capture_devices
            && self.input_probes.contains_key(&track_id)
        {
            return TrackInputStatus::Unavailable(error);
        }
        // A successful fresh inventory is authoritative even before the next
        // poll retires a stale idle probe. Active lanes were handled above.
        if matches!(self.capture_devices, Some((_, Ok(_))))
            && self.track_capture_settings(Some(track_id)).is_err()
        {
            return TrackInputStatus::Unavailable("the selected input or channel is unavailable");
        }
        let Some(probe) = self.input_probes.get(&track_id) else {
            if self.opening_input_for(track_id) {
                return TrackInputStatus::Opening;
            }
            if self.capture_devices.is_some()
                && self.track_capture_settings(Some(track_id)).is_err()
            {
                return TrackInputStatus::Unavailable(
                    "the selected input or channel is unavailable",
                );
            }
            return TrackInputStatus::Selected;
        };
        match &probe.input {
            Ok(input)
                if input.ready.is_none()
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

    /// Audio tracks whose input should be open: every armed one (to be ready),
    /// every monitored one (to be heard) and the selected one (for its meter).
    fn wanted_input_tracks(&self) -> Vec<u64> {
        self.project
            .tracks
            .iter()
            .filter(|track| {
                track.kind == TrackKind::Audio
                    && track.input_tap.is_none()
                    && (track.armed
                        || self.selected_track == Some(track.id)
                        || self.input_monitors.live(track))
            })
            .map(|track| track.id)
            .collect()
    }

    /// The input an armed AUTO track would record from right now.
    fn auto_input(&self, track_id: u64) -> Option<(cpal::DeviceId, String)> {
        let track = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)?;
        let auto = track.kind == TrackKind::Audio
            && track.armed
            && track.input_tap.is_none()
            && track.record_input_id.is_none()
            && track.record_input.is_none();
        if !auto {
            return None;
        }
        let (source, _) = self.track_capture_settings(Some(track_id)).ok()?;
        Some((source.id.clone(), source.label.clone()))
    }

    /// Remember which input each AUTO track showed when it was armed.
    pub(super) fn note_auto_inputs(&mut self) {
        let project = &self.project;
        self.auto_inputs.retain(|id, _| {
            project.tracks.iter().any(|track| {
                track.id == *id
                    && track.armed
                    && track.input_tap.is_none()
                    && track.record_input_id.is_none()
                    && track.record_input.is_none()
            })
        });
        let armed: Vec<u64> = self
            .project
            .tracks
            .iter()
            .filter(|track| track.armed)
            .map(|track| track.id)
            .collect();
        for id in armed {
            if !self.auto_inputs.contains_key(&id)
                && let Some(input) = self.auto_input(id)
            {
                self.auto_inputs.insert(id, input);
            }
        }
    }

    /// True, with the reason shown, when an AUTO track's input was replaced by
    /// another device since it was armed. The next Record uses the new one.
    pub(super) fn auto_input_changed(&mut self, track_ids: &[u64]) -> bool {
        let mut changes = Vec::new();
        for &id in track_ids {
            let Some((source, label)) = self.auto_input(id) else {
                continue;
            };
            if let Some((before, before_label)) = self.auto_inputs.get(&id)
                && *before != source
            {
                changes.push(format!("{before_label} → {label}"));
            }
            self.auto_inputs.insert(id, (source, label));
        }
        changes.dedup();
        if changes.is_empty() {
            return false;
        }
        self.error = Some(format!(
            "the automatic input changed since arming ({}). press record again to use it, or choose an input.",
            changes.join(", ")
        ));
        self.status = "recording not started".into();
        true
    }

    fn check_capture_owner(&self, source: &CaptureSource, track_id: u64) -> Result<(), String> {
        if source.id.host() != cpal::HostId::Alsa {
            return Ok(());
        }
        let monitor_owner = self.input_probes.iter().find_map(|(&id, probe)| {
            (id != track_id && probe.source_id == source.id && probe.input.is_ok()).then_some(id)
        });
        let recording_owner = self.recorder.as_ref().and_then(|rec| {
            rec.input_stream
                .as_ref()
                .is_some_and(PinnedCaptureStream::holds_alsa)
                .then_some(rec.track_id)
        });
        if let Some(owner) = recording_owner.or(monitor_owner) {
            return Err(format!(
                "track {owner} already owns the alsa input. finish its take or disarm it and select this track."
            ));
        }
        Ok(())
    }

    fn open_track_capture(
        &mut self,
        track_id: u64,
        source: &CaptureSource,
        channels: InputChannelMap,
        monitor: Arc<RecordingMonitor>,
    ) -> Result<CaptureInput, String> {
        let input = CaptureInput::open(
            source,
            channels,
            self.sample_rate,
            self.buffer_frames,
            monitor,
        )?;
        let saved = self
            .audio_health
            .jack_capture_to_restore
            .get(&track_id)
            .cloned();
        input.stream.restore_jack_route(saved.as_ref())?;
        // Keep the desired route for this track after restoration. It is
        // needed again when this stream is retired on Stop or a later take.
        if let Some(route) = input.stream.jack_route() {
            self.audio_health
                .jack_capture_to_restore
                .insert(track_id, route);
        }
        Ok(input)
    }

    pub(super) fn clear_track_capture_recovery(&mut self, track_id: u64) {
        if let Some(previous) = self.audio_health.jack_capture_to_restore.remove(&track_id)
            && self
                .audio_health
                .missing_jack_capture
                .as_ref()
                .is_some_and(|missing| missing.same_stream(&previous))
        {
            self.audio_health.missing_jack_capture = None;
        }
        self.cancel_input_open(track_id);
        self.input_probes.remove(&track_id);
        self.isolate_idle_monitor_ring(track_id);
    }

    fn recording_jack_lane_ids(recording: &ActiveRecording) -> Vec<u64> {
        let mut tracks = vec![recording.track_id];
        tracks.extend(recording.preview.secondary_track_ids());
        tracks.extend(recording.preview.lane_peak_track_ids());
        tracks.sort_unstable();
        tracks.dedup();
        tracks
    }

    pub(super) fn recording_lane_track_ids(&self) -> Vec<u64> {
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

    pub(super) fn poll_track_input(&mut self, ctx: &egui::Context) {
        if self.escape_is_free(ctx) {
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
        #[cfg(feature = "native-pipewire")]
        if self
            .current_audio_driver()
            .and_then(AudioDriver::pipewire_capture)
            .is_some()
        {
            self.retire_failed_input_monitors();
            self.clear_input_probes();
            self.poll_input_open(ctx, &[], &[]);
            if !self.wanted_input_tracks().is_empty() {
                repaint::motion(ctx);
            }
            return;
        }
        // Consume a completed inventory before checking MON. No newly resolved
        // AUTO device may attach to a ring with the old graph's live gain.
        if !self.wanted_input_tracks().is_empty() {
            self.capture_device_cache();
        }
        self.retire_failed_input_monitors();
        let recording_tracks = self.recording_lane_track_ids();
        // After the audio engine was lost, an input would start the next one.
        // That is up to the user.
        let wanted = if self.engine_is_lost() {
            Vec::new()
        } else {
            self.wanted_input_tracks()
        };
        self.poll_input_open(ctx, &wanted, &recording_tracks);
        // Close inputs nobody needs any more (disarmed and deselected), and
        // retire any competing probe for a lane owned by the active take.
        // Keep each retired JACK probe's peer mapping for the next open.
        let retired_routes: Vec<(u64, daw_engine::driver::JackRoute)> = self
            .input_probes
            .iter()
            .filter(|(id, _)| !wanted.contains(id) || recording_tracks.contains(id))
            .filter_map(|(&track_id, probe)| {
                let route = probe.input.as_ref().ok()?.stream.jack_route()?;
                Some((track_id, route))
            })
            .collect();
        for (track_id, route) in retired_routes {
            self.remember_jack_capture_route([track_id], &route);
        }
        self.input_probes
            .retain(|id, _| wanted.contains(id) && !recording_tracks.contains(id));
        if wanted.is_empty() {
            self.auto_inputs.clear();
            self.refresh_monitor_input_graph();
            return;
        }
        repaint::motion(ctx);
        self.note_auto_inputs();
        for track_id in wanted {
            // The recorder owns the single shared stream for every active lane.
            if recording_tracks.contains(&track_id) {
                continue;
            }
            let Ok((source, channels)) = self.track_capture_settings(Some(track_id)) else {
                // Failed/initial enumeration is not proof of disconnection.
                // A successful inventory missing the saved route is: retire
                // this idle probe, without clearing the selected id or JACK map.
                if matches!(self.capture_devices, Some((_, Ok(_))))
                    && let Some(probe) = self.input_probes.remove(&track_id)
                {
                    if let Some(route) = probe
                        .input
                        .as_ref()
                        .ok()
                        .and_then(|input| input.stream.jack_route())
                    {
                        self.remember_jack_capture_route([track_id], &route);
                    }
                    self.isolate_idle_monitor_ring(track_id);
                }
                continue;
            };
            let source = source.clone();
            if self.opening_input_for(track_id) {
                continue;
            }
            if source.id.host() == cpal::HostId::Jack
                && self.audio_health.missing_jack_capture.is_some()
            {
                continue;
            }
            let mut probe = self.input_probes.remove(&track_id);
            if let Some(current) = probe
                .as_mut()
                .filter(|probe| probe.matches(&source, channels, self.sample_rate))
            {
                if let Ok(input) = &mut current.input {
                    if let Err(error) = input.poll_ready() {
                        if let Some(route) = input.stream.jack_route() {
                            self.audio_health.missing_jack_capture = Some(route.clone());
                            self.audio_health
                                .jack_capture_to_restore
                                .insert(track_id, route);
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
            // user is moving quickly between inputs. A different physical
            // route must not feed an old graph whose gain is still ramping down.
            if probe
                .as_ref()
                .is_some_and(|probe| probe.source_id != source.id || probe.channels != channels)
            {
                self.isolate_idle_monitor_ring(track_id);
            }
            drop(probe);
            // A waiting take needs the input itself.
            if self.pending_queued_resume.is_none()
                && self.audio_health.input_opening.is_none()
                && let Err(error) = self
                    .check_capture_owner(&source, track_id)
                    .and_then(|()| self.begin_input_open(track_id, &source, channels))
            {
                self.input_probes.insert(
                    track_id,
                    InputProbe {
                        source_id: source.id,
                        channels,
                        rate: self.sample_rate,
                        input: Err(error),
                        attempted_at: Instant::now(),
                    },
                );
            }
        }
        self.refresh_monitor_input_graph();
    }

    /// Arm or disarm a track. Arming chooses what Record captures; hearing the
    /// input is the separate MON switch.
    pub(super) fn toggle_arm(&mut self, track_id: u64) {
        if self.view == View::Arrangement
            && self
                .project
                .tracks
                .iter()
                .any(|track| track.id == track_id && track.frozen.is_some())
        {
            self.error = Some("unfreeze the track before arming it in arrangement".into());
            return;
        }
        if self.settings.calibration_job.is_some() {
            self.error = Some("finish the latency measurement before recording".into());
            return;
        }
        if let Some(lost) = &self.audio_health.lost_device {
            self.error = Some(format!(
                "waiting for playback output {} before recording",
                lost.label
            ));
            return;
        }
        if self.recorder.is_some()
            && self
                .project
                .tracks
                .iter()
                .any(|track| track.id == track_id && track.kind == TrackKind::Audio)
        {
            self.status = "stop to change input".into();
            return;
        }
        toggle_track_arm(&mut self.project.tracks, track_id);
        self.go_on_after_engine_loss();
        self.dirty = true;
        self.volume_changed(track_id);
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

    /// With the transport stopped, keep an output stream running so monitored
    /// inputs are audible and armed ones start at once. Playback already
    /// renders the monitor nodes.
    pub(super) fn ensure_input_monitoring(&mut self) {
        if self.settings.calibration_job.is_some() {
            return;
        }
        if self.playing || !self.any_audio_input_wanted() {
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

    pub(super) fn prepare_track_take(
        &self,
        path: PathBuf,
        track_id: u64,
        tap: AudioInputTap,
        timing: Option<RecordingPlan>,
    ) -> Result<(ActiveRecording, TrackCapture), String> {
        let master = tap == AudioInputTap::Master;
        let node = if master {
            MASTER_ID
        } else {
            Self::tap_input_node(track_id)?
        };
        let buffer = self.sample_rate as usize * TAKE_BUFFER_SECONDS;
        let (mut capture, consumer, status) = TrackCapture::new(node, master, buffer);
        if let Some(plan) = timing {
            capture.set_range(plan.start, plan.end);
            if let Some((start, end)) = plan.loop_pass {
                capture.set_loop(start, end);
            }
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
                let remaining = daw_core::session::MAX_TAKE_LANES_PER_TRACK.saturating_sub(held);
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
            partial_path(&path),
            consumer,
            move || writer_status.producer_stopped(),
            self.sample_rate,
            2,
            Arc::clone(&preview),
            None,
            passes.clone(),
        )?;
        let recording = ActiveRecording {
            input_stream: None,
            tap: Some(status),
            timing,
            stop: Arc::new(AtomicBool::new(false)),
            #[cfg(feature = "native-pipewire")]
            native: None,
            worker: Some(worker),
            dropped: Arc::new(AtomicU64::new(0)),
            path,
            track_id,
            start_frame: self.playhead_frame,
            arm_frame: 0,
            armed_ns: 0,
            clock: Arc::new(CaptureClock {
                sample_rate: self.sample_rate,
                ..CaptureClock::default()
            }),
            output_delay_frames: 0,
            calibration: None,
            preview,
            alignment: RecordingAlignment::default(),
            progress_frames: 0,
            progress_at: Instant::now(),
            passes,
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
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        let (recording, capture) =
            match self.prepare_track_take(path.clone(), track_id, tap, timing) {
                Ok(parts) => parts,
                Err(error) => {
                    self.error = Some(error);
                    return;
                }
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
            self.driver
                .as_mut()
                .is_some_and(|driver| driver.controller().start_track_capture(capture).is_ok())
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
    fn plan_capture_targets(&self, track_ids: &[u64]) -> Result<Vec<CaptureTargetPlan>, String> {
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
                return Err(format!(
                    "armed track {track_id} is no longer an audio track"
                ));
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
    pub(super) fn recording_output_clock_available(&mut self) -> bool {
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
        if self.auto_input_changed(&track_ids) {
            return;
        }
        let plans = match self.plan_capture_targets(&track_ids) {
            Ok(plans) => plans,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        let source = plans[0].source.clone();
        if self.input_open_conflicts(&source, &track_ids) {
            return;
        }
        if source.id.host() == cpal::HostId::Jack
            && self.audio_health.missing_jack_capture.is_some()
        {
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
        self.input_probes
            .retain(|_, probe| probe.source_id != source.id);
        let open_started = Instant::now();
        let mut configs = Vec::with_capacity(plans.len());
        for plan in &plans {
            let monitor = Arc::clone(
                self.track_monitors
                    .entry(plan.track_id)
                    .or_insert_with(RecordingMonitor::shared),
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
        // Joining a rolling transport places every lane by its own measured
        // offset; different ones would pull the tracks apart.
        if timing.is_none()
            && let Some(driver) = self.driver.as_ref()
        {
            let offset = self.input_offset(&source, plans[0].channels, driver);
            if plans
                .iter()
                .any(|plan| self.input_offset(&source, plan.channels, driver) != offset)
            {
                prepared.abort();
                self.error = Some(CALIBRATION_CONFLICT.into());
                return;
            }
        }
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
        } else if started_transport && !self.start_recording_transport() {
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
                            clock: driver
                                .telemetry()
                                .live_clock()
                                .filter(|clock| clock.playing)?,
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
                preview: lane.preview,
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

    pub(super) fn start_audio_take(&mut self, slot: Option<SessionRecordTarget>) {
        self.start_audio_take_for(slot, None, None);
    }

    fn start_audio_take_for(
        &mut self,
        slot: Option<SessionRecordTarget>,
        explicit_target: Option<u64>,
        plan_override: Option<RecordingPlan>,
    ) {
        if self.recorder.is_some() {
            return;
        }
        if !self.recording_output_clock_available() {
            return;
        }
        if self.pending_queued_resume.take().is_some() {
            self.recording_context_generation = self.recording_context_generation.wrapping_add(1);
            self.status = "queued recording canceled".into();
        }
        if self.settings.calibration_job.is_some() {
            self.error = Some("finish the latency measurement before recording".into());
            return;
        }
        if slot.is_none() && self.clip_count() >= MAX_CLIPS {
            self.error = Some(format!(
                "free an arrangement clip slot before recording (limit {MAX_CLIPS})"
            ));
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
        if let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| Some(track.id) == selected)
            && let Some(tap) = track.input_tap
        {
            if let Some(slot) = slot {
                self.start_session_track_take(slot, tap);
            } else {
                self.start_track_take(track.id, tap);
            }
            return;
        }
        let target = selected.filter(|&id| {
            self.project
                .tracks
                .iter()
                .any(|track| track.id == id && track.kind == TrackKind::Audio)
        });
        if slot.is_none() && !self.arrangement_tracks_unfrozen(target) {
            return;
        }
        #[cfg(feature = "native-pipewire")]
        if self.backend == Backend::PipeWire {
            if self.current_audio_driver().is_none() {
                self.start_monitor_driver();
            }
            if self
                .current_audio_driver()
                .and_then(AudioDriver::pipewire_capture)
                .is_some()
            {
                if let Err(error) = self.start_pipewire_take(target) {
                    self.error = Some(error);
                }
                return;
            }
        }
        self.capture_devices_now();
        if selected.is_some_and(|id| self.auto_input_changed(&[id])) {
            return;
        }
        let (source, channels) = match self.track_capture_settings(selected) {
            Ok((source, channels)) => (source.clone(), channels),
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        if source.id.host() == cpal::HostId::Jack
            && self.audio_health.missing_jack_capture.is_some()
        {
            self.error = Some("waiting for the selected jack capture ports to return".into());
            return;
        }
        let input_name = &source.label;
        let track_id = target.unwrap_or(self.next_id);
        if self.input_open_conflicts(&source, &[track_id]) {
            return;
        }
        if target.is_none() && self.project.tracks.len() >= MAX_TRACKS {
            self.error = Some("maximum 48 tracks and groups".into());
            return;
        }
        let path = match next_take_path(track_id) {
            Ok(path) => path,
            Err(error) => {
                self.error = Some(error);
                return;
            }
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
        let input = self
            .input_probes
            .remove(&track_id)
            .filter(|probe| probe.matches(&source, channels, self.sample_rate));
        let probe_rate = input.as_ref().map(|probe| probe.rate);
        let input = input.and_then(|probe| probe.input.ok());
        if let Some(route) = input.as_ref().and_then(|input| input.stream.jack_route()) {
            self.remember_jack_capture_route([track_id], &route);
        }
        // The take uses the same pinned stream that feeds the track's monitor
        // ring, so an armed track keeps being heard while it records.
        let monitor = Arc::clone(
            self.track_monitors
                .entry(track_id)
                .or_insert_with(RecordingMonitor::shared),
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
                let remaining = daw_core::session::MAX_TAKE_LANES_PER_TRACK.saturating_sub(held);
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
        let input = input
            .filter(|_| probe_rate == Some(self.sample_rate))
            .map_or_else(
                || self.open_track_capture(track_id, &source, channels, Arc::clone(&monitor)),
                Ok,
            );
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
                            self.error =
                                Some("cannot start the transport for audio recording".into());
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
                            self.error =
                                Some("cannot start the transport for audio recording".into());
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
                let armed_ns = if timing.is_none() {
                    arm_capture(&parts.clock)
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
                let calibration =
                    self.driver
                        .as_ref()
                        .filter(|_| timing.is_none())
                        .and_then(|driver| {
                            Some(CalibratedTake {
                                clock: driver
                                    .telemetry()
                                    .live_clock()
                                    .filter(|clock| clock.playing)?,
                                offset: self.input_offset(&source, channels, driver)?,
                            })
                        });
                // Provisional start; the true first-buffer offset is resolved
                // when the callback delivers its first accepted buffer.
                let start_frame = timing.map_or_else(
                    || aligned_start_frame(arm_frame, 0, output_delay_frames),
                    |plan| plan.start,
                );
                let alignment = RecordingAlignment {
                    open_ms: open_started.elapsed().as_millis() as u64,
                    first_buffer_frames: 0,
                    output_delay_frames,
                    arm_frame,
                };
                self.recorder = Some(ActiveRecording {
                    input_stream: Some(parts.stream),
                    tap: None,
                    timing,
                    stop: parts.stopped,
                    #[cfg(feature = "native-pipewire")]
                    native: None,
                    worker: Some(parts.writer),
                    dropped: parts.dropped,
                    path: path.clone(),
                    track_id,
                    start_frame,
                    arm_frame,
                    armed_ns,
                    clock: parts.clock,
                    output_delay_frames,
                    calibration,
                    preview: parts.preview,
                    alignment,
                    progress_frames: 0,
                    progress_at: std::time::Instant::now(),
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
        let prior_clock = self
            .current_audio_driver()
            .map(|driver| Arc::clone(driver.telemetry()));
        let resolved_target = self.pipewire_take_target(resolved_target);
        let target = resolved_target.and_then(|id| {
            self.project
                .tracks
                .iter()
                .find(|track| track.id == id && track.kind == TrackKind::Audio)
        });
        let channels = match target {
            Some(track) => pipewire_track_channels(&self.pipewire, track)
                .ok_or("The track selects a different input from the native stereo endpoint")?,
            None => RecordInputChannels::Stereo,
        };
        let track_id = target.map_or(self.next_id, |track| track.id);
        let path = next_take_path(track_id)?;
        if target.is_none() {
            self.add_audio_track();
            if self.selected_track != Some(track_id) {
                return Err("Cannot add a track for the take".into());
            }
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
            if !self.playing {
                return Err("Cannot start the transport for audio recording".into());
            }
            self.wait_for_engine_transport();
        }
        let telemetry = self
            .driver
            .as_ref()
            .map(|driver| Arc::clone(driver.telemetry()))
            .ok_or("The audio driver stopped")?;
        if !prior_clock.is_some_and(|prior| Arc::ptr_eq(&prior, &telemetry)) {
            let Some(reopened) = capture.arm() else {
                if started_transport {
                    self.pause_playback();
                }
                return Err("The native stereo input stopped delivering buffers".into());
            };
            reader = reopened;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let native = Arc::new(NativeTakeStatus {
            first_project_frame: AtomicU64::new(u64::MAX),
            interrupted: AtomicBool::new(false),
        });
        let writer_status = Arc::clone(&native);
        let writer_stop = Arc::clone(&native);
        let clock = Arc::new(CaptureClock {
            sample_rate: self.sample_rate,
            ..CaptureClock::default()
        });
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
                    let start = telemetry
                        .recording_start
                        .load(Ordering::Acquire)
                        .checked_sub(1)?;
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
                            writer_status
                                .first_project_frame
                                .store(first, Ordering::Release);
                        }
                        let frame = PipeWireCapture::select_channels(frame, channels);
                        worker_clock.record_native_drained_frame();
                        worker_clock.meter_peak.store(
                            frame.left.abs().max(frame.right.abs()).to_bits(),
                            Ordering::Relaxed,
                        );
                        Some(frame)
                    }
                }
            },
            move || {
                stopped.load(Ordering::Acquire)
                    || writer_stop.interrupted.load(Ordering::Acquire)
                    || writer_clock.timed_finished.load(Ordering::Acquire)
            },
            self.sample_rate,
            if channels == RecordInputChannels::Stereo {
                2
            } else {
                1
            },
            Arc::clone(&preview),
            None,
            None,
        );
        let worker = match worker {
            Ok(worker) => worker,
            Err(error) => {
                if started_transport {
                    self.pause_playback();
                }
                return Err(error);
            }
        };
        let label = self
            .pipewire
            .input
            .as_deref()
            .unwrap_or("PipeWire stereo input");
        self.recorder = Some(ActiveRecording {
            input_stream: None,
            native: Some(native),
            tap: None,
            timing,
            stop,
            worker: Some(worker),
            dropped: Arc::new(AtomicU64::new(0)),
            path,
            track_id,
            start_frame: timing.map_or(arm_frame, |plan| plan.start),
            arm_frame,
            armed_ns,
            clock,
            output_delay_frames: 0,
            preview,
            alignment: RecordingAlignment {
                arm_frame,
                ..Default::default()
            },
            progress_frames: 0,
            progress_at: Instant::now(),
            calibration: None,
            passes: None,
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
        let Some(driver) = self.driver.as_ref() else {
            return;
        };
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

    pub(super) fn recorder_is_finalizing(&self) -> bool {
        self.recorder
            .as_ref()
            .is_some_and(|recording| recording.preview.is_finalizing())
    }

    pub(super) fn recorder_has_queued_intent(&self) -> bool {
        self.pending_queued_resume.is_some()
            || self
                .recorder
                .as_ref()
                .is_some_and(|recording| recording.preview.has_queued())
    }

    /// Explicit user seek/Return advances the transport context separately
    /// from natural playback movement and cancels any retained queued take.
    pub(super) fn note_explicit_transport_change(&mut self) -> bool {
        self.transport_context_revision = self.transport_context_revision.wrapping_add(1);
        self.explicit_restart_destination = None;
        // An explicit seek/Return owns the cursor now; a retained restart
        // origin from before it must not convert over the newer position when
        // the sample rate changes.
        self.pending_restart_origin = None;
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
    pub(super) fn transport_record_control(&self) -> TransportRecordControl {
        if self.midi_take.is_some() {
            TransportRecordControl {
                icon: "■",
                on: true,
                help: "finish and keep the midi take.".into(),
            }
        } else if self.audio_capture_active() {
            TransportRecordControl {
                icon: "■",
                on: true,
                help: "stop and keep the take as a wav clip.".into(),
            }
        } else if self.recorder_is_finalizing() {
            if self.recorder_has_queued_intent() {
                TransportRecordControl {
                    icon: "●",
                    on: true,
                    help: "record queued: the next take starts after this one finishes. press stop or escape to cancel the queued take.".into(),
                }
            } else {
                TransportRecordControl {
                    icon: "●",
                    on: false,
                    help: "queue the next take while the current take finishes.".into(),
                }
            }
        } else if self.pending_queued_resume.is_some() {
            TransportRecordControl {
                icon: "●",
                on: true,
                help: "record queued: the take starts when the input and the song are ready. press stop or escape to cancel the queued take.".into(),
            }
        } else if self.session_performance.is_some() {
            TransportRecordControl {
                icon: "■",
                on: true,
                help: "finish recording the session into arrangement.".into(),
            }
        } else if self.playing && self.playback_view == View::Session {
            TransportRecordControl {
                icon: "●",
                on: false,
                help: "record session launches into arrangement.".into(),
            }
        } else if !self.playing && self.view == View::Session {
            TransportRecordControl {
                icon: "●",
                on: false,
                help: "start arrangement recording, then launch session clips.".into(),
            }
        } else {
            TransportRecordControl {
                icon: "●",
                on: false,
                help: self.idle_record_help(),
            }
        }
    }

    /// What pressing Record does now. Armed tracks decide, not the selection.
    fn idle_record_help(&self) -> std::borrow::Cow<'static, str> {
        let name = |id: u64| {
            self.project
                .tracks
                .iter()
                .find(|track| track.id == id)
                .map_or("", |track| track.name.as_str())
        };
        match self.resolve_record_dispatch() {
            Err(reason) => format!("can't record yet: {reason}").into(),
            Ok(RecordDispatch::Audio { targets, arm_selected: false }) if targets.len() > 1 => {
                format!("record {} armed audio tracks together.", targets.len()).into()
            }
            Ok(RecordDispatch::Audio { targets, arm_selected: false }) if targets.len() == 1 => {
                format!("record audio into the armed track \"{}\".", name(targets[0])).into()
            }
            Ok(RecordDispatch::Audio { .. }) => "record audio into the selected audio track.".into(),
            Ok(RecordDispatch::Midi { track_id, arm_selected: false }) => format!(
                "record your midi keyboard into the armed track \"{}\". enable ovr to add to an existing clip.",
                name(track_id)
            ).into(),
            Ok(RecordDispatch::Midi { .. }) => {
                "record your midi keyboard. enable ovr to add to an existing clip.".into()
            }
        }
    }

    /// Why an idle empty-track detail action cannot honor its explicit target.
    fn empty_audio_track_record_block_reason(&self, track_id: u64) -> Option<&'static str> {
        let track = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id && track.kind == TrackKind::Audio)?;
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
                candidate.kind == TrackKind::Audio && (candidate.armed || candidate.id == track_id)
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
    pub(super) fn record_empty_audio_track_action(&mut self, track_id: u64) {
        if self.recorder.is_some()
            || self.waiting_for_record_start()
            || self.pending_queued_resume.is_some()
        {
            self.toggle_recording();
            return;
        }
        if !self
            .project
            .tracks
            .iter()
            .any(|track| track.id == track_id && track.kind == TrackKind::Audio)
        {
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
        let targets = audio_targets(&self.project, Some(track_id));
        if targets.is_empty() {
            self.error = Some("no audio track is available to record.".into());
            self.status = "recording not started".into();
            return;
        }
        let arm = (!target_was_armed).then_some(track_id);
        if self.queue_recording_behind_input(&targets, arm) {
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

    pub(super) fn empty_audio_track_record_control(
        &self,
        track_id: u64,
    ) -> (&'static str, &'static str, bool) {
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
                "a take is queued until the input and the song are ready. press stop or escape to cancel the queued take.",
                false,
            )
        } else if !self
            .project
            .tracks
            .iter()
            .any(|track| track.id == track_id && track.kind == TrackKind::Audio)
        {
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
    pub(super) fn audio_capture_active(&self) -> bool {
        self.recorder
            .as_ref()
            .is_some_and(|recording| !recording.preview.is_finalizing())
    }

    pub(super) fn transport_take_active(&self) -> bool {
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

    pub(super) fn finish_recording(&mut self) {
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
        self.recovery.note_take_ended();
        let slot = self.session_record_target.take();
        let _ = recording.preview.take_queued();
        let prior_error = self.error.take();
        let about_loss = self.is_loss_detail(prior_error.as_deref());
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
        if about_loss {
            self.name_loss_detail();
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
        self.recovery.note_take_ended();
        let slot = self.session_record_target.take();
        self.error = None;
        if let Some(route) = recording
            .input_stream
            .as_ref()
            .and_then(PinnedCaptureStream::jack_route)
        {
            self.remember_jack_capture_route(Self::recording_jack_lane_ids(&recording), &route);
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
    pub(super) fn wait_for_recording_finalization(&mut self) {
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

    pub(super) fn restart_after_publication(&mut self, warning: Option<String>) {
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
                self.deferred_publication_refresh = Some(DeferredPublicationRefresh::FullRestart);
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
            "recording finalizer thread could not start; recovery retried and completed. queued restart is disabled; review the takes that were kept."
                .to_string()
        });
        let mut outcome = if secondary.is_empty() {
            self.publish_prepared_single_take(recording, primary, slot, recovery_warning.clone())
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
                        self.status = format!(
                            "wav take saved at {}; not added to the project",
                            path.display()
                        );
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
                        calibration
                            .start(recording.clock.live_origin_ns.saturating_add(first_capture))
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
                let source_trim = calibrated_start.map_or(0, |frame| frame.min(0).unsigned_abs());
                let origin_frame = calibrated_start
                    .unwrap_or_else(|| timing.map_or(start_frame as i64, |plan| plan.start as i64));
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
                    warnings.push("track capture stopped because plug-in delay compensation changed. the contiguous portion was kept.".into());
                } else if interrupted {
                    warnings.push("track capture stopped after a transport discontinuity or busy input queue. the contiguous portion was kept.".into());
                }
                #[cfg(feature = "native-pipewire")]
                if native_interrupted {
                    warnings.push("Native capture was interrupted. Rusty kept the contiguous portion of the take.".into());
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
                            "audio capture was interrupted. review the take that was kept.".into()
                        } else {
                            match self.error.take() {
                                Some(existing) => format!(
                                    "{existing} audio capture was interrupted. review the take that was kept."
                                ),
                                None => {
                                    "audio capture was interrupted. review the take that was kept."
                                        .into()
                                }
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
                let (start_ticks, ticks, placement_offset_ns) = self.tap_take_placement_at_rate(
                    start_frame,
                    frames - source_trim,
                    capture_rate,
                );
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
                    self.show_recorded_clip();
                    self.dirty = true;
                    self.status = if fault_position.is_some() {
                        format!(
                            "recorded common-prefix wav take ({:.2}s, {} frames) to {} • capture warning",
                            frames as f64 / capture_rate as f64,
                            frames,
                            path.display()
                        )
                    } else {
                        format!(
                            "recorded wav take ({:.2}s, {} frames) to {} • {} dropped input frames",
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
                    format!(
                        "unfinalized audio remains at {}.",
                        partial_path(&recording.path).display()
                    )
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
                "recording finalization lost a track result; saved partials were preserved".into(),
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
        let mut metas =
            std::iter::once(primary_meta).chain(secondary_meta.into_iter().map(|lane| {
                (
                    lane.track_id,
                    lane.path,
                    lane.calibration,
                    lane.output_delay_frames,
                    lane.arm_frame,
                    lane.dropped.load(Ordering::Relaxed),
                )
            }));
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
                    let calibrated_start =
                        calibration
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
                        recovery_notes
                            .push(format!("{label}: recovery media at {}", path.display()));
                        preserved_media = true;
                        continue;
                    }
                    if source_trim >= frames {
                        problems.push(format!(
                            "{label}: the corrected take ends before the project starts"
                        ));
                        recovery_notes
                            .push(format!("{label}: recovery media at {}", path.display()));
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
                    if partial_exists {
                        recovery_notes.push(format!(
                            "{label}: unfinalized audio remains at {}",
                            partial_path(&path).display()
                        ));
                    }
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
                    if partial_exists {
                        recovery_notes.push(format!(
                            "{label}: unfinalized recovery audio remains at {}",
                            partial_path(&path).display()
                        ));
                    }
                    preserved_media |= partial_exists;
                }
                FinalizedLaneOutcome::PrepareFailed { path, error } => {
                    bounds.push((label.clone(), None));
                    lane_positions.push((label.clone(), None));
                    problems.push(format!(
                        "{label}: could not prepare the saved take: {error}; saved at {}",
                        path.display()
                    ));
                    recovery_notes.push(format!("{label}: recovery media at {}", path.display()));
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
            let (start_ticks, ticks, placement_offset_ns) = self.tap_take_placement_at_rate(
                lane.start_frame,
                lane.frames - lane.source_trim,
                capture_rate,
            );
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
        self.show_recorded_clip();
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
                "recorded {added} wav takes from {total} armed tracks • {dropped_total} dropped input frames"
            );
        } else {
            self.status = format!(
                "recorded {added} common-prefix wav takes from {total} armed tracks • capture warning"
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
        let native_interrupted = recording
            .native
            .as_ref()
            .is_some_and(|take| take.interrupted.load(Ordering::Acquire));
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
                let calibrated_start = recording
                    .calibration
                    .filter(|_| first_capture != u64::MAX)
                    .map(|calibration| {
                        calibration
                            .start(recording.clock.live_origin_ns.saturating_add(first_capture))
                    });
                let start_frame = calibrated_start
                    .map(|frame| frame.max(0) as u64)
                    .unwrap_or_else(|| {
                        tapped
                            .and_then(TrackCaptureStatus::first_frame)
                            .unwrap_or_else(|| {
                                recording.timing.map_or_else(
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
                let source_trim = calibrated_start.map_or(0, |frame| frame.min(0).unsigned_abs());
                let origin_frame = calibrated_start.unwrap_or_else(|| {
                    recording
                        .timing
                        .map_or(start_frame as i64, |plan| plan.start as i64)
                });
                let fault_position = fault_metrics
                    .map(|metrics| CaptureFaultPosition::from_lane(metrics, frames, origin_frame));
                #[cfg(feature = "native-pipewire")]
                let native_start = recording
                    .native
                    .as_ref()
                    .and_then(|take| take.first_frame());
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
                let publication = take
                    .verify_path(&partial)
                    .map_err(|error| {
                        format!("verify the finalized take {}: {error}", partial.display())
                    })
                    .and_then(|_| finalize_take(&partial, &path));
                if let Err(error) = publication {
                    self.error = Some(error);
                    self.status = "recording not added to the project".into();
                    return;
                }
                if let Some(slot) = slot {
                    let Some(plan) = recording.timing else {
                        self.status = format!("wav take saved at {}", path.display());
                        self.error = Some(
                            "the slot take has no timing plan. import the saved wav to use it."
                                .into(),
                        );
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
                            "the contiguous prefix was kept; review the take before using it.",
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
                            "audio capture was interrupted. review the take that was kept.".into()
                        } else {
                            match self.error.take() {
                                Some(existing) => format!(
                                    "{existing} audio capture was interrupted. review the take that was kept."
                                ),
                                None => {
                                    "audio capture was interrupted. review the take that was kept."
                                        .into()
                                }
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
                    self.error = Some(format!(
                        "arrangement clip limit reached. free a slot and import the saved take at {}",
                        path.display()
                    ));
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
                    return;
                }
                let (start_ticks, ticks, placement_offset_ns) = self.tap_take_placement_at_rate(
                    start_frame,
                    frames - source_trim,
                    capture_rate,
                );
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
                    self.show_recorded_clip();
                    self.dirty = true;
                    self.status = if capture_fault {
                        format!(
                            "recorded common-prefix wav take ({:.2}s, {} frames) to {} • capture warning",
                            frames as f64 / capture_rate as f64,
                            frames,
                            path.display()
                        )
                    } else {
                        format!(
                            "recorded wav take ({:.2}s, {} frames) to {} • {} dropped input frames",
                            frames as f64 / capture_rate as f64,
                            frames,
                            path.display(),
                            dropped
                        )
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
                        warnings.push("track capture stopped because plug-in delay compensation changed. the contiguous portion was kept.".into());
                    } else if interrupted {
                        warnings.push("track capture stopped after a transport discontinuity or busy input queue. the contiguous portion was kept.".into());
                    }
                    #[cfg(feature = "native-pipewire")]
                    if native_interrupted {
                        warnings.push("Native capture was interrupted. Rusty kept the contiguous portion of the take.".into());
                    }
                    let warning = (!warnings.is_empty()).then(|| warnings.join(" "));
                    self.error = warning.clone();
                    let padding = recording.clock.timed_first_offset.load(Ordering::Acquire);
                    if padding > 0 {
                        self.status
                            .push_str(&format!(" • {padding} leading frames filled with silence"));
                    }
                    if let Some(first) = native_start {
                        eprintln!(
                            "Rusty PipeWire take finished: frames={frames}; rate={}Hz; first_project_frame={first}",
                            capture_rate
                        );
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
                eprintln!(
                    "Rusty recording writer failed: captured_frames={}; dropped={dropped}; rate={}Hz; {e}",
                    recording.clock.committed_frames(),
                    capture_rate
                );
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
                .map_err(|error| {
                    format!("verify the finalized take {}: {error}", partial.display())
                })
                .and_then(|_| finalize_take(&partial, path))
            {
                Ok(()) => (
                    format!("{label}: recovery media at {}", path.display()),
                    true,
                ),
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
            recovery.push((candidate.label, candidate.path, Ok(candidate.take)));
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
                "recording finalization lost a track result; saved partials were preserved".into(),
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
                .map_or_else(
                    || format!("track {}", lane.track_id),
                    |track| format!("'{}'", track.name),
                );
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
                            calibration
                                .start(recording.clock.live_origin_ns.saturating_add(first_capture))
                        });
                    let start_frame = calibrated_start
                        .map(|frame| frame.max(0) as u64)
                        .unwrap_or_else(|| {
                            timing.map_or_else(
                                || {
                                    aligned_start_frame(
                                        lane.arm_frame,
                                        first_buffer_frames,
                                        lane.output_delay_frames,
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
                    self.fail_group_publication(problems, Vec::new(), recovery, finalized_recovery);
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
            let (start_ticks, ticks, placement_offset_ns) = self.tap_take_placement_at_rate(
                lane.start_frame,
                lane.frames - lane.source_trim,
                capture_rate,
            );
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
        self.show_recorded_clip();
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
                "recorded {added} wav takes from {total} armed tracks • {dropped_total} dropped input frames"
            );
        } else {
            self.status = format!(
                "recorded {added} common-prefix wav takes from {total} armed tracks • capture warning"
            );
            self.error = warning.clone();
        }
        self.restart_after_publication(warning);
    }

    pub(super) fn tap_take_placement_at_rate(
        &self,
        start_frame: u64,
        frames: u64,
        rate: u32,
    ) -> (i64, i64, i64) {
        let rate = rate.max(1);
        let map = self.playback_tempo_map();
        let frame_at = |tick| {
            map.sample_frame_at(MusicalTime::from_ticks(tick), rate)
                .unwrap_or(0)
        };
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
    pub(super) fn tap_take_placement(&self, start_frame: u64, frames: u64) -> (i64, i64, i64) {
        self.tap_take_placement_at_rate(start_frame, frames, self.sample_rate)
    }

    /// Detect a microphone that stopped delivering frames mid-take. The take
    /// is finalized rather than discarded: audio already written is valid and
    /// the user gets an explicit "partial take saved" error instead of a
    /// recording that silently looks alive.
    pub(super) fn poll_recording_input(&mut self) {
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
            self.recovery.note_take_ended();
            let slot = self.session_record_target.take();
            let queued = recording.preview.take_queued();
            let generation = recording.clock.generation;
            let prior_error = self.error.take();
            let about_loss = self.is_loss_detail(prior_error.as_deref());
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
                        "recording finalization result did not match the capture generation".into(),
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
            if about_loss {
                self.name_loss_detail();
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
                    self.pending_queued_resume = Some(QueuedRecordIntent {
                        ready_since: Instant::now(),
                        ..intent
                    });
                    // Before the next take, so that a save waits for this one only.
                    self.start_next_save();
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
        if recording
            .worker
            .as_ref()
            .is_some_and(|writer| writer.is_finished())
        {
            self.finish_recording();
            return;
        }
        if recording.preview.has_secondary() && recording.preview.any_secondary_finished() {
            self.finish_recording();
            return;
        }
        if self.recorder.as_ref().is_some_and(|recording| {
            // A minute early: the writer itself refuses to pass the limit.
            let channels = match recording.clock.widest_lane.load(Ordering::Relaxed) {
                1 => 1,
                _ => 2,
            };
            let frames = recording
                .tap
                .as_ref()
                .map_or_else(|| recording.clock.committed_frames(), |tap| tap.frames());
            recording.passes.is_none()
                && frames
                    >= wav_frame_limit(channels)
                        .saturating_sub(u64::from(recording.clock.sample_rate) * 60)
        }) {
            self.finish_recording();
            let note =
                "recording stopped before the 4 GB size limit of a wav file. the take is kept.";
            self.error = Some(match self.error.take() {
                Some(error) => format!("{note} {error}"),
                None => note.into(),
            });
            return;
        }
        let Some(recording) = self.recorder.as_ref() else {
            return;
        };
        if let Some(tap) = &recording.tap {
            let frames = tap.frames();
            let start = tap.first_frame();
            let interrupted = tap.interrupted();
            if interrupted
                || (frames == recording.progress_frames
                    && !waiting
                    && recording.progress_at.elapsed() >= CAPTURE_STALL_TIMEOUT)
            {
                self.finish_recording();
                return;
            }
            if let Some(recording) = self.recorder.as_mut()
                && (waiting || frames != recording.progress_frames)
            {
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
                if let Some(first) = recording
                    .native
                    .as_ref()
                    .and_then(|take| take.first_frame())
                {
                    recording.start_frame = first;
                }
                let first = recording.clock.first_capture.load(Ordering::Acquire);
                if recording.timing.is_none() && first != u64::MAX {
                    let offset = ns_to_frames(first.saturating_sub(recording.armed_ns), rate);
                    if offset != recording.alignment.first_buffer_frames {
                        recording.alignment.first_buffer_frames = offset;
                        recording.start_frame = recording.calibration.map_or_else(
                            || {
                                aligned_start_frame(
                                    recording.arm_frame,
                                    offset,
                                    recording.output_delay_frames,
                                )
                            },
                            |calibration| {
                                calibration
                                    .start(recording.clock.live_origin_ns.saturating_add(first))
                                    .max(0) as u64
                            },
                        );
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
        if self
            .recorder
            .as_ref()
            .is_some_and(|recording| recording.native.is_some())
        {
            if let Some(recording) = self.recorder.as_ref() {
                recording.clock.note_capture_stall();
            }
            self.note_input_loss();
            self.clear_input_monitors();
            self.finish_recording();
            let outcome = self.error.take().unwrap_or_else(|| self.status.clone());
            self.error = Some(format!(
                "native capture stopped delivering audio. {outcome}"
            ));
            self.name_loss_detail();
            return;
        }
        if let Some(recording) = self.recorder.as_ref() {
            recording.clock.note_capture_stall();
        }
        self.stop_after_capture_failure(&format!(
            "recording input stopped delivering frames at {seconds:.2}s"
        ));
    }

    fn stop_after_capture_failure(&mut self, message: &str) {
        if self.engine_is_lost() {
            // The device is fine.
            self.stop_after_engine_loss();
            return;
        }
        eprintln!("Rusty capture interrupted: {message}");
        self.audio_health.missing_jack_capture = self
            .recorder
            .as_ref()
            .and_then(|recording| recording.input_stream.as_ref()?.jack_route());
        self.audio_health.probed_at = None;
        self.note_input_loss();
        self.stop_after_stream_failure();
        self.error = Some(match self.interrupted_take_outcome() {
            Some(outcome) => format!("{message}. {outcome}"),
            None => format!("{message}."),
        });
        self.name_loss_detail();
        self.status = "recording stopped: capture interrupted".into();
    }

    /// What became of a take that was just interrupted, or `None` while its
    /// files are still draining: publication reports the outcome then.
    pub(super) fn interrupted_take_outcome(&mut self) -> Option<String> {
        let error = self.error.take();
        if error.is_none() && self.recorder_is_finalizing() {
            return None;
        }
        Some(error.unwrap_or_else(|| self.status.clone()))
    }

    pub(super) fn jack_capture_routes(
        &self,
    ) -> Vec<(Arc<CaptureClock>, daw_engine::driver::JackRoute)> {
        let active = self.recorder.as_ref().and_then(|recording| {
            Some((
                Arc::clone(&recording.clock),
                recording.input_stream.as_ref()?.jack_route()?,
            ))
        });
        active
            .into_iter()
            .chain(self.input_probes.values().filter_map(|probe| {
                let input = probe.input.as_ref().ok()?;
                Some((Arc::clone(&input.clock), input.stream.jack_route()?))
            }))
            .collect()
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
                        .map_or_else(
                            || format!("track {}", plan.track_id),
                            |track| track.name.clone(),
                        );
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
            return Err(format!(
                "armed track {track_id} is no longer an audio track"
            ));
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
        let Some(intent) = self.record_intent(&armed, None) else {
            return;
        };
        if let Some(recording) = self.recorder.as_ref() {
            recording.preview.set_queued(Some(intent));
        }
        self.status = "record queued • stop or escape to cancel".into();
    }

    /// Everything a waiting Record press must find unchanged when it starts.
    pub(super) fn record_intent(
        &mut self,
        tracks: &[u64],
        arm: Option<u64>,
    ) -> Option<QueuedRecordIntent> {
        let targets = match self.capture_target_snapshot(tracks) {
            Ok(targets) => targets,
            Err(error) => {
                self.error = Some(format!("cannot queue recording: {error}"));
                return None;
            }
        };
        let cursor_frame = self.playhead_frame;
        let resolved_cursor_frame = self.recording_cursor_on_saved_map(cursor_frame);
        let plan = self.recording_plan_for_saved_cursor(resolved_cursor_frame);
        Some(QueuedRecordIntent {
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
            arm,
            ready_since: Instant::now(),
        })
    }

    /// A save gave the song its file, or another one. It is the same song.
    pub(super) fn queued_take_follows_save(&mut self, path: &Path) {
        let before = &self.project_path;
        let follow = |intent: &mut QueuedRecordIntent| {
            if intent.project_path == *before {
                intent.project_path = Some(path.to_path_buf());
            }
        };
        if let Some(recording) = &self.recorder {
            let mut control = recording.preview.control.lock().unwrap();
            control.queued.iter_mut().for_each(follow);
        }
        self.pending_queued_resume.iter_mut().for_each(follow);
    }

    fn cancel_queued_recording(&mut self, message: impl Into<String>) -> bool {
        self.error = Some(message.into());
        self.status = "queued recording canceled".into();
        false
    }

    /// Recording-plan inputs (count-in, punch, loop) are bound into queued
    /// intent. Any mutation invalidates and cancels it immediately, so a
    /// temporary change and revert cannot resurrect an automatic take.
    pub(super) fn note_recording_plan_changed(&mut self) {
        self.recording_plan_revision = self.recording_plan_revision.wrapping_add(1);
        let pending = self.pending_queued_resume.take().is_some();
        let active_queued = if let Some(recording) = self.recorder.as_ref() {
            let mut control = recording.preview.control.lock().unwrap();
            control.queued.take().is_some()
        } else {
            false
        };
        if pending || active_queued {
            self.recording_context_generation = self.recording_context_generation.wrapping_add(1);
            self.error = Some("queued recording canceled: the recording plan changed.".into());
            self.status = "queued recording canceled".into();
        }
    }

    pub(super) fn cancel_queued_recording_for_audio_reconfiguration(
        &mut self,
        reason: &str,
    ) -> bool {
        let mut canceled = self.pending_queued_resume.take().is_some();
        if let Some(recording) = self.recorder.as_ref() {
            let mut control = recording.preview.control.lock().unwrap();
            canceled |= control.queued.take().is_some();
        }
        if canceled {
            self.recording_context_generation = self.recording_context_generation.wrapping_add(1);
            self.error = Some(format!("queued recording canceled: {reason}"));
            self.status = "queued recording canceled".into();
        }
        canceled
    }

    /// Clear a published-but-not-started queued take because the recording
    /// context changed. Returns true when an intent was canceled.
    pub(super) fn cancel_pending_queued_recording(&mut self, message: Option<&str>) -> bool {
        let canceled = self.pending_queued_resume.take().is_some();
        if canceled {
            self.recording_context_generation = self.recording_context_generation.wrapping_add(1);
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
            return self
                .cancel_queued_recording("queued recording canceled: another take is active.");
        }
        if intent.was_playing && self.playback_output_missing_for_recording() {
            return self.cancel_queued_recording(
                "queued recording canceled: the audio output is not available.",
            );
        }
        let saves = &self.recovery.saves;
        if let Some(previous) = self.error.take_if(|error| !saves.complained(error)) {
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
            return self
                .cancel_queued_recording("queued recording canceled: the recording plan changed.");
        }
        if self.project.name != intent.project_name || self.project_path != intent.project_path {
            return self.cancel_queued_recording("queued recording canceled: the project changed.");
        }
        if !armed_midi_track_ids(&self.project).is_empty() {
            return self.cancel_queued_recording(
                "queued recording canceled: a MIDI track became armed while audio finalization drained.",
            );
        }
        let armed = audio_targets(&self.project, intent.arm);
        let expected = intent
            .targets
            .iter()
            .map(|target| target.track_id)
            .collect::<Vec<_>>();
        if armed != expected {
            return self
                .cancel_queued_recording("queued recording canceled: the armed tracks changed.");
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
            let Some(track) = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == target.track_id && track.kind == TrackKind::Audio)
            else {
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
                return self
                    .cancel_queued_recording("queued recording canceled: the transport started.");
            }
            if self.playhead_frame != intent.cursor_frame {
                return self
                    .cancel_queued_recording("queued recording canceled: the playhead moved.");
            }
        } else if !self.playing {
            return self
                .cancel_queued_recording("queued recording canceled: the transport stopped.");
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
    /// Returns false when the renderer could not be stopped; the queued take
    /// must then be canceled rather than started against a closed stream.
    fn pause_playback_for_queued_recording(&mut self) -> bool {
        self.pending_empty_lane_seek = None;
        if self.playing && self.playback_view == View::Session {
            self.sync_session_active();
        }
        self.finish_midi_take();
        self.finish_automation_writes();
        self.playing = false;
        let parked = self.park_driver();
        self.midi_reset_routing();
        self.playing = false;
        self.schedule = ArrangementSchedule::default();
        self.status = "paused".into();
        parked
    }

    /// Revalidate and start a queued take. Media preparation must already be
    /// available in `prepared_live_media_override` when this is called from
    /// publication polling.
    pub(super) fn resume_queued_recording(&mut self, intent: QueuedRecordIntent) -> bool {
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
            if !self.pause_playback_for_queued_recording() {
                // A rejected stop closed the output. Never open capture or
                // writers after that failure: the take would run on no clock.
                if self.error.is_none() {
                    self.error = Some(
                        "queued recording could not stop playback; nothing was recorded.".into(),
                    );
                }
                self.status = "queued recording canceled".into();
                return false;
            }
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
        if expected.len() > 1 {
            self.start_multi_audio_take_with_plan(expected, Some(intent.plan));
        } else {
            self.start_audio_take_for(None, expected.first().copied(), Some(intent.plan));
        }
        if self.recorder.is_some()
            && let Some(track_id) = intent.arm
        {
            self.arm_track_after_recording_start(track_id);
        }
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

    pub(super) fn toggle_recording(&mut self) {
        let starts_transport = !self.playing
            && self.recorder.is_none()
            && self.midi_take.is_none()
            && self.session_performance.is_none()
            && self.settings.calibration_job.is_none()
            && self.pending_queued_resume.is_none()
            && !self.recorder_is_finalizing()
            && !self.waiting_for_record_start();
        if starts_transport && !self.record_plugins_ready(StartRequest::Record) {
            return;
        }
        self.with_plugins_in_place(Self::toggle_recording_now);
    }

    fn toggle_recording_now(&mut self) {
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
            self.status = if self.queued_take_awaits_input() {
                QUEUED_BEHIND_INPUT
            } else {
                "record queued • preparing playback media…"
            }
            .into();
            return;
        }
        if self.midi_take.is_some() {
            let slot_take = self.session_record_target.is_some();
            self.finish_midi_take();
            if self.playing && !slot_take {
                self.restart_for_edit();
            }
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
                    arm_selected,
                } => {
                    if !self.arrangement_tracks_unfrozen(targets.iter().copied()) {
                        return;
                    }
                    let arm = targets.first().copied().filter(|_| arm_selected);
                    if self.queue_recording_behind_input(&targets, arm) {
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
#[path = "studio_recorder_tests.rs"]
mod recorder_tests;

/// Best-effort output latency prediction for probe reporting only. Starts a
/// short silent stream so CPAL can report callback-to-playback delay; this is
/// never used as an acoustic round-trip measurement.
fn probe_output_delay_us(rate: u32) -> u64 {
    let _shared = daw_engine::process::shared_scope();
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
                delay = telemetry
                    .predicted_playback_delay_us
                    .load(Ordering::Relaxed);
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

pub(crate) fn probe_live_capture() -> Result<(), String> {
    let rate = Studio::negotiate_sample_rate();
    let sources = Studio::available_input_devices()?;
    let source = select_capture_source(None, &sources)?;
    let path = std::env::temp_dir().join(format!(
        "rustie-input-probe-{}-{}.wav",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    ));
    let partial = partial_path(&path);
    let result = (|| -> Result<(), String> {
        let open_at = std::time::Instant::now();
        let monitor = RecordingMonitor::shared();
        let channels = InputChannelMap::default().for_source(source.channels);
        let mut input = CaptureInput::open(
            source,
            channels,
            rate,
            CAPTURE_FRAGMENT_FRAMES,
            Arc::clone(&monitor),
        )?;
        input.wait_ready()?;
        let parts = input.prepare_take(&path, rate, channels, None)?;
        let armed_ns = arm_capture(&parts.clock);
        let open_ms = open_at.elapsed().as_millis();
        let started_at = std::time::Instant::now();
        std::thread::sleep(Duration::from_millis(350));
        drop(parts.stream); // stop hardware callback before draining and finalizing WAV
        let capture_elapsed_ms = started_at.elapsed().as_millis();
        parts.stopped.store(true, Ordering::Release);
        let frames = parts
            .writer
            .join()
            .map_err(|_| "WAV writer panicked".to_string())??
            .frames();
        finalize_take(&partial, &path)?;
        let wav = hound::WavReader::open(&path).map_err(|e| e.to_string())?;
        if frames < rate as u64 / 10 || wav.spec().sample_rate != rate {
            return Err(format!(
                "Short or incorrectly clocked recording: {frames} frames at {rate}Hz, last backend-reported input age {:.0}ms",
                parts.clock.input_age_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0
            ));
        }
        let first_capture = parts.clock.first_capture.load(Ordering::Acquire);
        let first_buffer_frames = if first_capture == u64::MAX {
            0
        } else {
            ns_to_frames(first_capture.saturating_sub(armed_ns), rate)
        };
        let output_delay_us = probe_output_delay_us(rate);
        let output_delay_frames = ns_to_frames(output_delay_us.saturating_mul(1_000), rate);
        println!(
            "Live capture probe PASSED: source={}, rate={}Hz, frames={}, dropped={}, monitor_frames={}, opened={}ms, captured={}ms, wav_duration={:.1}ms, first_buffer={:.2}ms, output_delay_prediction={:.2}ms, net_alignment_offset={:+.2}ms, wav_channels={}, wav_bits={} (temporary WAV removed)",
            source.label,
            rate,
            frames,
            parts.dropped.load(Ordering::Relaxed),
            monitor.next_index(),
            open_ms,
            capture_elapsed_ms,
            frames as f64 * 1000.0 / rate as f64,
            first_buffer_frames as f64 * 1000.0 / rate as f64,
            output_delay_frames as f64 * 1000.0 / rate as f64,
            (first_buffer_frames as i64 - output_delay_frames as i64) as f64 * 1000.0 / rate as f64,
            wav.spec().channels,
            wav.spec().bits_per_sample
        );
        Ok(())
    })();
    let _ = fs::remove_file(&path); // discard captured audio on success or failure
    let _ = fs::remove_file(&partial);
    result
}

/// Device-free reproduction of the exact take pipeline: ring buffer, WAV
/// writer, finalize/rename and header validation. A 220 Hz bed plus a click
/// at exactly 2.000 s lets the probe report expected versus actual transient
/// position. This is synthetic evidence, not a microphone or loopback test.
pub(crate) fn probe_synthetic_recording() -> Result<(), String> {
    let rate = Studio::negotiate_sample_rate();
    let frames = rate as u64 * 10;
    let transient_at = rate as u64 * 2;
    let path = std::env::temp_dir().join(format!(
        "rustie-synthetic-recording-probe-{}-{}.wav",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    ));
    let partial = partial_path(&path);
    let result = (|| -> Result<(), String> {
        let (mut producer, consumer) = rtrb::RingBuffer::<StereoFrame>::new(
            usize::try_from(frames)
                .unwrap_or(usize::MAX)
                .saturating_add(1024),
        );
        let stopped = Arc::new(AtomicBool::new(false));
        let writer = spawn_wav_writer(
            partial.clone(),
            consumer,
            Arc::clone(&stopped),
            rate,
            2,
            Arc::new(CapturePreview::new()),
        )?;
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
                .push(StereoFrame {
                    left: sample,
                    right: -sample,
                })
                .map_err(|_| "Synthetic capture ring unexpectedly full".to_string())?;
        }
        stopped.store(true, Ordering::Release);
        let written = writer
            .join()
            .map_err(|_| "WAV writer panicked".to_string())??
            .frames();
        finalize_take(&partial, &path)?;
        let mut wav = hound::WavReader::open(&path).map_err(|e| e.to_string())?;
        let spec = wav.spec();
        let samples = wav
            .samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        if written != frames || samples.len() as u64 != frames * 2 {
            return Err(format!(
                "Synthetic take length mismatch: written={written}, samples={}, expected_frames={frames}",
                samples.len()
            ));
        }
        let actual = samples
            .as_chunks::<2>()
            .0
            .iter()
            .position(|frame| frame[0].abs() > 0.5)
            .map(|index| index as u64)
            .ok_or("Synthetic click was not found in the WAV")?;
        if actual != transient_at {
            return Err(format!(
                "Synthetic transient found at frame {actual}, expected {transient_at}"
            ));
        }
        if spec.channels != 2
            || spec.sample_rate != rate
            || spec.bits_per_sample != 32
            || spec.sample_format != hound::SampleFormat::Float
        {
            return Err(format!("Synthetic WAV header wrong: {spec:?}"));
        }
        println!(
            "Synthetic 10s recording probe PASSED: rate={rate}Hz, frames={written}, duration={:.3}s, channels={}, bits={}, transient_expected_frame={transient_at}, transient_actual_frame={actual}, delta_frames={}, peak_window={:.2}",
            written as f64 / rate as f64,
            spec.channels,
            spec.bits_per_sample,
            actual as i64 - transient_at as i64,
            samples
                .iter()
                .fold(0.0_f32, |peak, sample| peak.max(sample.abs())),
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
            ring.write(StereoFrame {
                left: level,
                right: level,
            });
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
    fn mon_returns_the_input_through_the_channel_and_arming_stays_silent() {
        let mut studio = studio();
        studio.add_audio_track();
        let first = studio.selected_track.unwrap();
        studio.add_audio_track();
        let second = studio.selected_track.unwrap();
        let playing = studio.playing;
        let playhead = studio.playhead_frame;
        let both_fed = [(first, 0.2), (second, 0.1)];

        // The monitor nodes exist but are silent, armed or not.
        assert_eq!(stopped_peak(&mut studio, &both_fed), 0.0);
        studio.toggle_arm(first);
        studio.toggle_arm(second);
        assert_eq!(
            stopped_peak(&mut studio, &both_fed),
            0.0,
            "arming alone is silent"
        );

        studio.dirty = false;
        studio.toggle_input_monitor(first);
        assert!(!studio.dirty, "MON is not a project edit");
        assert_eq!(
            studio.playing, playing,
            "MON never starts or stops playback"
        );
        assert_eq!(
            studio.playhead_frame, playhead,
            "MON never moves the playhead"
        );
        let one = stopped_peak(&mut studio, &both_fed);
        assert!(
            (one - 0.2).abs() < 0.01,
            "monitored input heard at unity: {one}"
        );

        studio.toggle_input_monitor(second);
        let both = stopped_peak(&mut studio, &both_fed);
        assert!(
            (both - 0.3).abs() < 0.01,
            "two monitored inputs heard at once: {both}"
        );

        // The channel's fader applies to what you monitor.
        studio.project.track_mut(first).unwrap().volume = 0.5;
        let faded = stopped_peak(&mut studio, &[(first, 0.2), (second, 0.0)]);
        assert!(
            (faded - 0.1).abs() < 0.01,
            "monitor follows the fader: {faded}"
        );

        // Disarming changes neither MON switch.
        studio.toggle_arm(first);
        studio.toggle_arm(second);
        assert!(stopped_peak(&mut studio, &both_fed) > 0.15);
        studio.toggle_input_monitor(first);
        studio.toggle_input_monitor(second);
        assert_eq!(stopped_peak(&mut studio, &both_fed), 0.0);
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
