// SPDX-License-Identifier: GPL-3.0-or-later
// FACTORY: third-party content packs in the Library, the MULTI-SAMPLER
// device, sample audition and the Credits & Licences window.
//
// Packs live outside the project (daw_core::content). The index is read on a
// worker thread at start-up; searching and filtering run over the in-memory
// index and only recompute when the query or a filter changes. Rows are
// virtualised, so tens of thousands of sounds stay responsive. Audition uses
// its own small output stream, so it works whether or not the project plays.

use daw_core::content::{AssetRecord, ContentLibrary, InstalledPack, content_root};
use daw_core::preview::{PreviewItem, PreviewManifest, instrument_id, kit_id, native_preset_id};
use daw_core::{MULTISAMPLER_BANK, MultiSamplerState};
use daw_core::recorded::{LoadBudget, RecordedCatalogue};
use daw_engine::multisample::{
    LoadProgress, MultiSampleSet, MultiSamplerHandle, MultiSamplerInstrument, MultiSamplerShared,
    load_multisample,
};
use rubato::Resampler as _;
use std::io::ErrorKind;
use std::sync::{
    Condvar as PreviewCondvar, Mutex as PreviewMutex,
    atomic::{AtomicBool as PreviewAtomicBool, AtomicU64 as PreviewAtomicU64},
};

// ------------------------------------------------------------------ audition

/// Longest audition loaded into memory. Factory previews are at most a few
/// seconds; a long imported sample is truncated rather than allowed to grow
/// without a bound. Decoding runs off the audio callback and stops at this
/// prefix, so a long source is never fully decoded before trimming.
const MAX_PREVIEW_SECONDS: usize = 60;

/// Maximum SFZ mapping or include file read by the raw fallback resolver.
const MAX_SFZ_READ_BYTES: usize = 4 * 1024 * 1024;

/// Frames handed to tempo analysis and cancellation checks at a time.
const PREVIEW_ANALYSIS_CHUNK: usize = 65_536;

/// Tempo metadata known by the caller for one preview row.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct PreviewSoundHint {
    loop_kind: Option<bool>,
    bpm: Option<f64>,
}

/// Tempo-match request for the next preview when the transport plays.
fn preview_tempo_request(
    playing: bool,
    project_bpm: f64,
    hint: PreviewSoundHint,
) -> Option<TempoMatchRequest> {
    if !playing || !project_bpm.is_finite() || project_bpm <= 0.0 {
        return None;
    }
    Some(TempoMatchRequest {
        project_bpm,
        source_bpm: hint.bpm,
        loop_kind: hint.loop_kind,
    })
}

/// Shared between the UI and the audition stream's callback. The callback
/// only reads atomics and `try_lock`s, so it never waits on the UI.
#[derive(Default)]
struct PreviewShared {
    playback: std::sync::Mutex<PreviewPlayback>,
    looping: std::sync::atomic::AtomicBool,
    volume_bits: std::sync::atomic::AtomicU32,
}

#[derive(Default)]
struct PreviewPlayback {
    frames: Option<Arc<[StereoFrame]>>,
    position: usize,
    playing: bool,
}

impl PreviewShared {
    fn stop(&self) {
        let mut playback = self.playback.lock().unwrap();
        playback.playing = false;
        playback.position = 0;
    }

    fn render(&self, data: &mut [f32], channels: usize) {
        let Ok(mut playback) = self.playback.try_lock() else {
            data.fill(0.0);
            return;
        };
        let PreviewPlayback { frames, position, playing } = &mut *playback;
        let Some(frames) = frames.as_deref().filter(|_| *playing) else {
            data.fill(0.0);
            return;
        };
        let volume = f32::from_bits(self.volume_bits.load(Ordering::Relaxed));
        let looping = self.looping.load(Ordering::Relaxed);
        // Keep the cursor and playing flag under the same guard as Stop.
        *playing = fill_preview_block(data, channels, frames, volume, looping, position);
    }
}

/// How a preview should follow the running project tempo. Only built while
/// the transport plays; stopping or a plain click previews the raw sound.
#[derive(Clone, Debug, PartialEq)]
struct TempoMatchRequest {
    project_bpm: f64,
    /// Tempo metadata from the asset, when the library already knows it.
    source_bpm: Option<f64>,
    /// `Some(true)` for loops and musical previews, `Some(false)` for
    /// one-shots, `None` to decide from duration and detected tempo.
    loop_kind: Option<bool>,
}

/// What the player announces when a preview was time-matched.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PreviewTempoMatch {
    source_bpm: f64,
    target_bpm: f64,
    speed: f64,
}

/// One finished audition decode, peaks and tempo already measured off the
/// UI thread.
struct PreviewDecoded {
    frames: Arc<[StereoFrame]>,
    peaks: Arc<[f32]>,
    /// `Some(None)` means the sound has no clear tempo.
    tempo: Option<Option<daw_engine::tempo::TempoEstimate>>,
    matched: Option<PreviewTempoMatch>,
}

type PreviewLoad = mpsc::Receiver<Result<PreviewDecoded, String>>;

/// One preview decode/analysis/warp failure. Cancellation is normal when a
/// newer click or Stop supersedes a job; it is never shown as an error.
#[derive(Debug)]
enum PreviewFailure {
    Cancelled,
    Message(String),
}

impl PreviewFailure {
    fn message(error: impl ToString) -> Self {
        Self::Message(error.to_string())
    }
}

fn preview_cancelled(cancel: &PreviewAtomicBool) -> bool {
    cancel.load(Ordering::Acquire)
}

/// User-facing status context for an asynchronous preview attempt.
#[derive(Clone, Debug)]
struct PreviewPresentation {
    loading_status: String,
    playing_status: String,
    failure_prefix: String,
    diagnostics: Option<String>,
}

/// The item named in the player under the factory credits box.
#[derive(Clone, Debug)]
struct PreviewTrack {
    id: String,
    name: String,
    path: PathBuf,
    /// Canonical pack boundary for raw-fallback sources; reopened playback
    /// must stay inside this boundary off the UI thread.
    source_pack_root: Option<PathBuf>,
    /// Loading/success/failure status context for async audition completion.
    presentation: Option<PreviewPresentation>,
    /// Tempo metadata from the browsed row, kept so PLAY can recompute the
    /// match from the current transport position instead of reusing a stale
    /// tempo from an earlier playhead.
    hint: PreviewSoundHint,
}

/// One preview request handled by the single persistent audition worker.
struct PreviewJob {
    path: PathBuf,
    source_pack_root: Option<PathBuf>,
    rate: u32,
    tempo_match: Option<TempoMatchRequest>,
    cancel: Arc<PreviewAtomicBool>,
    result: mpsc::Sender<Result<PreviewDecoded, String>>,
}

#[derive(Default)]
struct PreviewQueueState {
    pending: Option<PreviewJob>,
    current: Option<Arc<PreviewAtomicBool>>,
    shutdown: bool,
}

/// At most one running job and one latest pending job. Submitting a newer
/// audition cancels both the running and any queued earlier request, so rapid
/// clicks cannot accumulate detached decode/analysis/warp workers.
struct PreviewQueue {
    state: PreviewMutex<PreviewQueueState>,
    ready: PreviewCondvar,
}

impl PreviewQueue {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: PreviewMutex::new(PreviewQueueState::default()),
            ready: PreviewCondvar::new(),
        })
    }

    fn submit(&self, job: PreviewJob) {
        let mut state = self.state.lock().unwrap();
        if let Some(pending) = state.pending.take() {
            pending.cancel.store(true, Ordering::Release);
        }
        if let Some(current) = state.current.take() {
            current.store(true, Ordering::Release);
        }
        state.pending = Some(job);
        self.ready.notify_one();
    }

    fn cancel_current(&self) {
        let mut state = self.state.lock().unwrap();
        if let Some(pending) = state.pending.take() {
            pending.cancel.store(true, Ordering::Release);
        }
        if let Some(current) = state.current.take() {
            current.store(true, Ordering::Release);
        }
    }

    fn shutdown(&self) {
        let mut state = self.state.lock().unwrap();
        state.shutdown = true;
        if let Some(pending) = state.pending.take() {
            pending.cancel.store(true, Ordering::Release);
        }
        if let Some(current) = state.current.take() {
            current.store(true, Ordering::Release);
        }
        self.ready.notify_all();
    }

    fn next_job(&self) -> Option<PreviewJob> {
        let mut state = self.state.lock().unwrap();
        loop {
            if state.shutdown {
                return None;
            }
            if let Some(job) = state.pending.take() {
                if job.cancel.load(Ordering::Acquire) {
                    continue;
                }
                state.current = Some(Arc::clone(&job.cancel));
                return Some(job);
            }
            state = self.ready.wait(state).unwrap();
        }
    }

    fn finish_current(&self, cancel: &Arc<PreviewAtomicBool>) {
        let mut state = self.state.lock().unwrap();
        if state
            .current
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, cancel))
        {
            state.current = None;
        }
    }
}

#[derive(Default)]
struct PreviewWorkerStats {
    started: PreviewAtomicU64,
    finished: PreviewAtomicU64,
    cancelled: PreviewAtomicU64,
    active: PreviewAtomicU64,
    max_active: PreviewAtomicU64,
    /// Worker threads that have left the queue loop (including after a
    /// nonblocking teardown detached them).
    exited: PreviewAtomicU64,
}

struct PreviewWorker {
    queue: Arc<PreviewQueue>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl PreviewWorker {
    fn spawn() -> std::io::Result<Self> {
        let (worker, _stats) = Self::spawn_with(execute_preview_job)?;
        Ok(worker)
    }

    fn spawn_with(
        run: impl Fn(&PreviewJob) + Send + 'static,
    ) -> std::io::Result<(Self, Arc<PreviewWorkerStats>)> {
        let queue = PreviewQueue::new();
        let stats = Arc::new(PreviewWorkerStats::default());
        let thread_queue = Arc::clone(&queue);
        let thread_stats = Arc::clone(&stats);
        let handle = std::thread::Builder::new()
            .name("rusty-audition".into())
            .spawn(move || preview_worker_loop(&thread_queue, &thread_stats, run))?;
        Ok((
            Self {
                queue,
                handle: Some(handle),
            },
            stats,
        ))
    }
}

impl Drop for PreviewWorker {
    fn drop(&mut self) {
        // Cancel queued/running work and wake an idle worker. Never join:
        // the thread may be blocked in a file open/read on a stalled local,
        // removable or network volume, and UI teardown must stay nonblocking.
        // The worker owns only Arc/owned state (queue, stats, job) and never
        // borrows the previewer, so detaching it is safe; it checks shutdown
        // and cancellation and exits once any blocking syscall returns.
        self.queue.shutdown();
        if let Some(handle) = self.handle.take() {
            drop(handle);
        }
    }
}

fn preview_worker_loop(
    queue: &PreviewQueue,
    stats: &PreviewWorkerStats,
    run: impl Fn(&PreviewJob),
) {
    while let Some(job) = queue.next_job() {
        if preview_cancelled(&job.cancel) {
            stats.cancelled.fetch_add(1, Ordering::AcqRel);
            queue.finish_current(&job.cancel);
            continue;
        }
        stats.started.fetch_add(1, Ordering::AcqRel);
        let active = stats.active.fetch_add(1, Ordering::AcqRel) + 1;
        stats.max_active.fetch_max(active, Ordering::AcqRel);
        run(&job);
        stats.active.fetch_sub(1, Ordering::AcqRel);
        if preview_cancelled(&job.cancel) {
            stats.cancelled.fetch_add(1, Ordering::AcqRel);
        } else {
            stats.finished.fetch_add(1, Ordering::AcqRel);
        }
        queue.finish_current(&job.cancel);
    }
    stats.exited.fetch_add(1, Ordering::AcqRel);
}

fn execute_preview_job(job: &PreviewJob) {
    if preview_cancelled(&job.cancel) {
        return;
    }
    let file = match open_preview_source(job) {
        Ok(file) => file,
        Err(error) => {
            if !preview_cancelled(&job.cancel) {
                let _ = job.result.send(Err(error));
            }
            return;
        }
    };
    let outcome = decode_preview_job_from_file(
        &file,
        &job.path,
        job.rate,
        job.tempo_match.as_ref(),
        &job.cancel,
    );
    send_preview_outcome(job, outcome);
}

fn send_preview_outcome(job: &PreviewJob, outcome: Result<PreviewDecoded, PreviewFailure>) {
    match outcome {
        Ok(decoded) => {
            if !preview_cancelled(&job.cancel) {
                let _ = job.result.send(Ok(decoded));
            }
        }
        Err(PreviewFailure::Cancelled) => {}
        Err(PreviewFailure::Message(error)) => {
            if !preview_cancelled(&job.cancel) {
                let _ = job.result.send(Err(error));
            }
        }
    }
}

/// Open a preview source once. Raw fallback sources must be regular files
/// whose actually-opened descriptor resolves inside the canonical pack root.
fn open_preview_source(job: &PreviewJob) -> Result<std::fs::File, String> {
    if let Some(pack_root) = &job.source_pack_root {
        let metadata = std::fs::symlink_metadata(&job.path).map_err(|error| {
            format!(
                "raw preview source is unavailable {}: {error}",
                job.path.display()
            )
        })?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(format!(
                "raw preview source is not a regular file: {}",
                job.path.display()
            ));
        }
        let canonical = job.path.canonicalize().map_err(|error| {
            format!(
                "raw preview source cannot be resolved {}: {error}",
                job.path.display()
            )
        })?;
        if !canonical.starts_with(pack_root) {
            return Err(format!(
                "raw preview source escapes the content pack: {}",
                job.path.display()
            ));
        }
        let file = std::fs::File::open(&job.path).map_err(|error| {
            format!(
                "raw preview source is unavailable {}: {error}",
                job.path.display()
            )
        })?;
        let opened_metadata = file.metadata().map_err(|error| {
            format!(
                "raw preview source metadata {}: {error}",
                job.path.display()
            )
        })?;
        if !opened_metadata.is_file() {
            return Err(format!(
                "raw preview source is not a regular file: {}",
                job.path.display()
            ));
        }
        use std::os::fd::AsRawFd as _;
        let fd_link = format!("/proc/self/fd/{}", file.as_raw_fd());
        let opened_path = std::fs::read_link(&fd_link).map_err(|error| {
            format!(
                "raw preview source cannot be verified {}: {error}",
                job.path.display()
            )
        })?;
        let opened_text = opened_path.to_string_lossy();
        let normalized = opened_text
            .strip_suffix(" (deleted)")
            .unwrap_or(&opened_text);
        if !Path::new(normalized).starts_with(pack_root) {
            return Err(format!(
                "raw preview source escapes the content pack: {}",
                job.path.display()
            ));
        }
        Ok(file)
    } else {
        std::fs::File::open(&job.path)
            .map_err(|error| daw_engine::AudioLoadError::Io(error).to_string())
    }
}

/// Job pipeline around a decode/read step. Tests inject a deliberately
/// blocked read here to exercise teardown while a filesystem call is stalled.
#[cfg(test)]
fn execute_preview_job_with(
    job: &PreviewJob,
    decode: impl FnOnce(
        &Path,
        u32,
        Option<&TempoMatchRequest>,
        &PreviewAtomicBool,
    ) -> Result<PreviewDecoded, PreviewFailure>,
) {
    if preview_cancelled(&job.cancel) {
        return;
    }
    let outcome = decode(&job.path, job.rate, job.tempo_match.as_ref(), &job.cancel);
    send_preview_outcome(job, outcome);
}

/// What a fallback lookup needs to resolve off the UI thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RawFallbackTarget {
    Instrument { pack: usize, index: usize },
    Kit { pack: usize, index: usize },
}

/// Outcome of resolving a raw fallback source. Missing assets and mapping
/// errors stay distinct so a broken mapping is never offered to the decoder.
#[derive(Clone, Debug, PartialEq, Eq)]
enum RawFallbackResult {
    Audio(RawFallbackAudio),
    MissingSource(PathBuf),
    Error(String),
}

/// A validated raw fallback source with the canonical pack boundary that must
/// still contain it when the decode worker reopens it (including on replay).
#[derive(Clone, Debug, PartialEq, Eq)]
struct RawFallbackAudio {
    path: PathBuf,
    pack_root: PathBuf,
}

struct RawFallbackJob {
    library: Arc<ContentLibrary>,
    target: RawFallbackTarget,
    cancel: Arc<PreviewAtomicBool>,
    result: mpsc::Sender<RawFallbackResult>,
}

#[derive(Default)]
struct RawFallbackQueueState {
    pending: Option<RawFallbackJob>,
    current: Option<Arc<PreviewAtomicBool>>,
    shutdown: bool,
}

/// Single-worker, latest-only queue for raw fallback mapping. Mirrors the
/// audition queue: a newer click cancels the running and queued lookup.
struct RawFallbackQueue {
    state: PreviewMutex<RawFallbackQueueState>,
    ready: PreviewCondvar,
}

impl RawFallbackQueue {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: PreviewMutex::new(RawFallbackQueueState::default()),
            ready: PreviewCondvar::new(),
        })
    }

    fn submit(&self, job: RawFallbackJob) {
        let mut state = self.state.lock().unwrap();
        if let Some(pending) = state.pending.take() {
            pending.cancel.store(true, Ordering::Release);
        }
        if let Some(current) = state.current.take() {
            current.store(true, Ordering::Release);
        }
        state.pending = Some(job);
        self.ready.notify_one();
    }

    fn cancel_current(&self) {
        let mut state = self.state.lock().unwrap();
        if let Some(pending) = state.pending.take() {
            pending.cancel.store(true, Ordering::Release);
        }
        if let Some(current) = state.current.take() {
            current.store(true, Ordering::Release);
        }
    }

    fn shutdown(&self) {
        let mut state = self.state.lock().unwrap();
        state.shutdown = true;
        if let Some(pending) = state.pending.take() {
            pending.cancel.store(true, Ordering::Release);
        }
        if let Some(current) = state.current.take() {
            current.store(true, Ordering::Release);
        }
        self.ready.notify_all();
    }

    fn next_job(&self) -> Option<RawFallbackJob> {
        let mut state = self.state.lock().unwrap();
        loop {
            if state.shutdown {
                return None;
            }
            if let Some(job) = state.pending.take() {
                if job.cancel.load(Ordering::Acquire) {
                    continue;
                }
                state.current = Some(Arc::clone(&job.cancel));
                return Some(job);
            }
            state = self.ready.wait(state).unwrap();
        }
    }

    fn finish_current(&self, cancel: &Arc<PreviewAtomicBool>) {
        let mut state = self.state.lock().unwrap();
        if state
            .current
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, cancel))
        {
            state.current = None;
        }
    }
}

struct RawFallbackWorker {
    queue: Arc<RawFallbackQueue>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl RawFallbackWorker {
    fn spawn() -> std::io::Result<Self> {
        let queue = RawFallbackQueue::new();
        let thread_queue = Arc::clone(&queue);
        let handle = std::thread::Builder::new()
            .name("rusty-preview-source".into())
            .spawn(move || raw_fallback_worker_loop(&thread_queue))?;
        Ok(Self {
            queue,
            handle: Some(handle),
        })
    }
}

impl Drop for RawFallbackWorker {
    fn drop(&mut self) {
        self.queue.shutdown();
        if let Some(handle) = self.handle.take() {
            drop(handle);
        }
    }
}

fn raw_fallback_worker_loop(queue: &RawFallbackQueue) {
    while let Some(job) = queue.next_job() {
        if preview_cancelled(&job.cancel) {
            queue.finish_current(&job.cancel);
            continue;
        }
        let result = resolve_raw_fallback(&job.library, job.target, &job.cancel);
        if let Some(result) = result
            && !preview_cancelled(&job.cancel)
        {
            let _ = job.result.send(result);
        }
        queue.finish_current(&job.cancel);
    }
}

/// Resolve one raw fallback off the UI thread. Returns None when cancelled.
fn resolve_raw_fallback(
    library: &ContentLibrary,
    target: RawFallbackTarget,
    cancel: &PreviewAtomicBool,
) -> Option<RawFallbackResult> {
    if preview_cancelled(cancel) {
        return None;
    }
    let result = match target {
        RawFallbackTarget::Instrument { pack, index } => {
            let Some(installed) = library.packs.get(pack) else {
                return Some(RawFallbackResult::Error(
                    "the content pack is no longer installed".into(),
                ));
            };
            let Some(inst) = installed.manifest.instruments.get(index) else {
                return Some(RawFallbackResult::Error(
                    "the instrument is no longer in the pack".into(),
                ));
            };
            resolve_instrument_raw_fallback(installed, inst, cancel)
        }
        RawFallbackTarget::Kit { pack, index } => {
            let Some(installed) = library.packs.get(pack) else {
                return Some(RawFallbackResult::Error(
                    "the content pack is no longer installed".into(),
                ));
            };
            let Some(kit) = installed.manifest.kits.get(index) else {
                return Some(RawFallbackResult::Error(
                    "the kit is no longer in the pack".into(),
                ));
            };
            resolve_kit_raw_fallback(installed, kit, cancel)
        }
    };
    (!preview_cancelled(cancel)).then_some(result)
}

fn canonical_pack_root(pack: &InstalledPack) -> Result<PathBuf, RawFallbackResult> {
    let root = pack.dir.canonicalize().map_err(|error| {
        RawFallbackResult::Error(format!(
            "pack folder is unavailable: {}: {error}",
            pack.dir.display()
        ))
    })?;
    if !root.is_dir() {
        return Err(RawFallbackResult::Error(format!(
            "pack folder is not a directory: {}",
            pack.dir.display()
        )));
    }
    Ok(root)
}

#[cfg(test)]
type TextReadHook = Option<(PathBuf, std::sync::mpsc::Sender<()>)>;

#[cfg(test)]
fn text_read_hook() -> &'static std::sync::Mutex<TextReadHook> {
    static HOOK: std::sync::OnceLock<std::sync::Mutex<TextReadHook>> =
        std::sync::OnceLock::new();
    HOOK.get_or_init(|| std::sync::Mutex::new(None))
}

#[cfg(test)]
fn set_text_read_hook(path: PathBuf, opened: std::sync::mpsc::Sender<()>) {
    *text_read_hook().lock().unwrap() = Some((path, opened));
}

#[cfg(test)]
fn clear_text_read_hook() {
    *text_read_hook().lock().unwrap() = None;
}

#[cfg(test)]
fn note_text_read(path: &Path) {
    if let Some((hooked, opened)) = text_read_hook().lock().unwrap().as_ref()
        && hooked == path
    {
        let _ = opened.send(());
    }
}

/// Read a regular text file with a hard per-file and cumulative size bound,
/// descriptor containment check and cancellation checks. Opening with
/// O_NONBLOCK prevents a named pipe or device from blocking the sole fallback
/// worker, and `/proc/self/fd` verifies the actually opened file stays inside
/// the canonical content pack boundary before any bytes are consumed.
fn read_regular_text_bounded(
    path: &Path,
    pack_root: &Path,
    max_bytes: usize,
    remaining_total: &mut usize,
    cancel: &PreviewAtomicBool,
) -> Result<String, String> {
    use std::io::Read as _;
    use std::os::fd::AsRawFd as _;
    use std::os::unix::fs::OpenOptionsExt;

    if preview_cancelled(cancel) {
        return Err("preview source lookup cancelled".into());
    }
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| format!("open failed: {error}"))?;
    #[cfg(test)]
    note_text_read(path);
    let metadata = file
        .metadata()
        .map_err(|error| format!("metadata failed: {error}"))?;
    if !metadata.file_type().is_file() {
        return Err("not a regular file".into());
    }
    let fd_link = format!("/proc/self/fd/{}", file.as_raw_fd());
    let opened_path = std::fs::read_link(&fd_link)
        .map_err(|error| format!("opened descriptor could not be verified: {error}"))?;
    let opened_text = opened_path.to_string_lossy();
    let normalized = opened_text
        .strip_suffix(" (deleted)")
        .unwrap_or(&opened_text);
    if !Path::new(normalized).starts_with(pack_root) {
        return Err("opened file escapes the content pack".into());
    }
    if metadata.len() > max_bytes as u64 {
        return Err(format!("file exceeds {max_bytes} byte limit"));
    }
    if metadata.len() > *remaining_total as u64 {
        return Err("cumulative mapping input exceeds byte limit".into());
    }
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        if preview_cancelled(cancel) {
            return Err("preview source lookup cancelled".into());
        }
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("read failed: {error}"))?;
        if read == 0 {
            break;
        }
        if bytes.len().saturating_add(read) > max_bytes {
            return Err(format!("file exceeds {max_bytes} byte limit"));
        }
        if read > *remaining_total {
            return Err("cumulative mapping input exceeds byte limit".into());
        }
        *remaining_total -= read;
        bytes.extend_from_slice(&buffer[..read]);
    }
    if preview_cancelled(cancel) {
        return Err("preview source lookup cancelled".into());
    }
    String::from_utf8(bytes).map_err(|_| "file is not valid UTF-8 text".into())
}

/// Resolve one accepted recorded instrument's raw mapping to one real zone
/// sample nearest middle C. All paths are checked against the canonical pack
/// boundary; includes must exist and stay inside the pack.
fn resolve_instrument_raw_fallback(
    pack: &InstalledPack,
    inst: &daw_core::content::InstrumentDef,
    cancel: &PreviewAtomicBool,
) -> RawFallbackResult {
    if preview_cancelled(cancel) {
        return RawFallbackResult::Error("preview source lookup cancelled".into());
    }
    let pack_root = match canonical_pack_root(pack) {
        Ok(root) => root,
        Err(result) => return result,
    };
    let gate = instrument_preview_gate(&pack.manifest.id, &inst.sfz);
    if let Err(reason) = gate {
        return RawFallbackResult::Error(format!(
            "instrument is not an accepted recorded patch: {reason}"
        ));
    }
    let Some(sfz_path) = pack.file(&inst.sfz) else {
        return RawFallbackResult::Error(format!(
            "instrument mapping path is unsafe: {}",
            inst.sfz
        ));
    };
    let sfz_canonical = match sfz_path.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return RawFallbackResult::MissingSource(sfz_path);
        }
        Err(error) => {
            return RawFallbackResult::Error(format!(
                "cannot inspect instrument mapping {}: {error}",
                sfz_path.display()
            ));
        }
    };
    if !sfz_canonical.starts_with(&pack_root) {
        return RawFallbackResult::Error(format!(
            "instrument mapping escapes the content pack: {}",
            sfz_path.display()
        ));
    }
    let mut read_budget = MAX_SFZ_READ_BYTES.saturating_mul(4);
    let text = match read_regular_text_bounded(
        &sfz_path,
        &pack_root,
        MAX_SFZ_READ_BYTES,
        &mut read_budget,
        cancel,
    ) {
        Ok(text) => text,
        Err(error) => {
            return RawFallbackResult::Error(format!(
                "cannot read instrument mapping {}: {error}",
                sfz_path.display()
            ));
        }
    };
    if preview_cancelled(cancel) {
        return RawFallbackResult::Error("preview source lookup cancelled".into());
    }
    let Some(dir) = sfz_path.parent() else {
        return RawFallbackResult::Error(format!(
            "instrument mapping has no folder: {}",
            sfz_path.display()
        ));
    };
    let mut include = |name: &str| -> Result<Option<String>, String> {
        if preview_cancelled(cancel) {
            return Err("preview source lookup cancelled".into());
        }
        if !daw_core::content::is_contained(name) {
            return Err(format!("include path is unsafe: {name}"));
        }
        let candidate = dir.join(name);
        let canonical = match candidate.canonicalize() {
            Ok(path) => path,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(format!("missing include: {name}"));
            }
            Err(error) => {
                return Err(format!("cannot inspect include {name}: {error}"));
            }
        };
        if !canonical.starts_with(&pack_root) {
            return Err(format!("include escapes the content pack: {name}"));
        }
        read_regular_text_bounded(
            &candidate,
            &pack_root,
            MAX_SFZ_READ_BYTES,
            &mut read_budget,
            cancel,
        )
        .map(Some)
        .map_err(|error| format!("cannot read include {name}: {error}"))
    };
    let parsed = match daw_core::sfz::parse_sfz_cancellable(
        &text,
        &mut include,
        &|| preview_cancelled(cancel),
    ) {
        Ok(parsed) => parsed,
        Err(error) => {
            if preview_cancelled(cancel) {
                return RawFallbackResult::Error("preview source lookup cancelled".into());
            }
            return RawFallbackResult::Error(format!(
                "cannot parse instrument mapping {}: {error}",
                sfz_path.display()
            ));
        }
    };
    if preview_cancelled(cancel) {
        return RawFallbackResult::Error("preview source lookup cancelled".into());
    }
    let mut best_existing: Option<(u16, PathBuf)> = None;
    let mut first_missing: Option<PathBuf> = None;
    for region in parsed.regions {
        if preview_cancelled(cancel) {
            return RawFallbackResult::Error("preview source lookup cancelled".into());
        }
        if region.sample.is_empty() || !daw_core::content::is_contained(&region.sample) {
            return RawFallbackResult::Error(format!(
                "sample path is unsafe in {}",
                sfz_path.display()
            ));
        }
        let path = dir.join(&region.sample);
        let distance = if region.lokey <= 60 && 60 <= region.hikey {
            0
        } else {
            (60_i16 - i16::from(region.lokey))
                .unsigned_abs()
                .min((60_i16 - i16::from(region.hikey)).unsigned_abs())
        };
        match path.canonicalize() {
            Ok(canonical) => {
                if !canonical.starts_with(&pack_root) {
                    return RawFallbackResult::Error(format!(
                        "sample path escapes the content pack: {}",
                        path.display()
                    ));
                }
                if canonical.is_file() {
                    if best_existing
                        .as_ref()
                        .is_none_or(|(best, _)| distance < *best)
                    {
                        best_existing = Some((distance, canonical));
                    }
                } else if first_missing.is_none() {
                    first_missing = Some(path);
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                if first_missing.is_none() {
                    first_missing = Some(path);
                }
            }
            Err(error) => {
                return RawFallbackResult::Error(format!(
                    "cannot inspect sample {}: {error}",
                    path.display()
                ));
            }
        }
    }
    if let Some((_, path)) = best_existing {
        RawFallbackResult::Audio(RawFallbackAudio { path, pack_root })
    } else if let Some(path) = first_missing {
        RawFallbackResult::MissingSource(path)
    } else {
        RawFallbackResult::Error(format!(
            "instrument mapping {} has no playable sample regions",
            sfz_path.display()
        ))
    }
}

/// Resolve one kit pad raw fallback against the canonical pack boundary.
fn resolve_kit_raw_fallback(
    pack: &InstalledPack,
    kit: &daw_core::content::KitDef,
    cancel: &PreviewAtomicBool,
) -> RawFallbackResult {
    if preview_cancelled(cancel) {
        return RawFallbackResult::Error("preview source lookup cancelled".into());
    }
    let pack_root = match canonical_pack_root(pack) {
        Ok(root) => root,
        Err(result) => return result,
    };
    if kit.pads.is_empty() {
        return RawFallbackResult::Error(format!("drum kit {} has no pads", kit.name));
    }
    let mut first_missing: Option<PathBuf> = None;
    for pad in &kit.pads {
        if preview_cancelled(cancel) {
            return RawFallbackResult::Error("preview source lookup cancelled".into());
        }
        let Some(path) = pack.file(&pad.path) else {
            return RawFallbackResult::Error(format!(
                "kit pad path is unsafe: {}",
                pad.path
            ));
        };
        match path.canonicalize() {
            Ok(canonical) => {
                if !canonical.starts_with(&pack_root) {
                    return RawFallbackResult::Error(format!(
                        "kit pad escapes the content pack: {}",
                        path.display()
                    ));
                }
                if canonical.is_file() {
                    return RawFallbackResult::Audio(RawFallbackAudio {
                        path: canonical,
                        pack_root,
                    });
                }
                if first_missing.is_none() {
                    first_missing = Some(path);
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                if first_missing.is_none() {
                    first_missing = Some(path);
                }
            }
            Err(error) => {
                return RawFallbackResult::Error(format!(
                    "cannot inspect kit pad {}: {error}",
                    path.display()
                ));
            }
        }
    }
    first_missing
        .map(RawFallbackResult::MissingSource)
        .unwrap_or_else(|| RawFallbackResult::Error(format!("drum kit {} has no pad samples", kit.name)))
}

struct RawFallbackPending {
    id: String,
    name: String,
    hint: PreviewSoundHint,
    receiver: mpsc::Receiver<RawFallbackResult>,
    cancel: Arc<PreviewAtomicBool>,
    presentation: PreviewPresentation,
}

/// Fill one output callback from the audition buffer. Pure apart from the
/// caller's position, so the end-of-buffer and loop rules are testable
/// without an audio device. Returns whether the voice is still playing.
fn fill_preview_block(
    data: &mut [f32],
    channels: usize,
    frames: &[StereoFrame],
    volume: f32,
    looping: bool,
    position: &mut usize,
) -> bool {
    if frames.is_empty() {
        return false;
    }
    let channels = channels.max(1);
    let mut pos = *position;
    for out in data.chunks_mut(channels) {
        if pos >= frames.len() {
            if looping {
                pos = 0;
            } else {
                *position = pos;
                return false;
            }
        }
        let frame = &frames[pos];
        out[0] = frame.left * volume;
        if channels > 1 {
            out[1] = frame.right * volume;
        }
        pos += 1;
    }
    *position = pos;
    true
}

struct SamplePreviewer {
    stream: Option<cpal::Stream>,
    rate: u32,
    shared: Arc<PreviewShared>,
    loading: Option<(PathBuf, PreviewLoad)>,
    /// Peak envelope of the last auditioned file, for the waveform view.
    peaks: Option<(PathBuf, Arc<[f32]>, usize)>,
    track: Option<PreviewTrack>,
    looping: bool,
    /// Set by the stream error callback. Polling drops the stream and lets
    /// the next PLAY recreate it after a device change.
    stream_error: Arc<std::sync::atomic::AtomicBool>,
    error: Option<String>,
    /// Tempo of the last auditioned file, measured in its decode thread.
    /// Display only: previewing never changes a project.
    tempo: Option<Option<daw_engine::tempo::TempoEstimate>>,
    /// The last preview's tempo match, when the transport was playing.
    tempo_match: Option<PreviewTempoMatch>,
    /// One persistent worker for all auditions. It cancels superseded work
    /// instead of spawning a detached thread per click.
    worker: Option<PreviewWorker>,
    /// Cancellation token of the newest loading request.
    current_cancel: Option<Arc<PreviewAtomicBool>>,
    /// Latest completed audition result with its presentation context.
    last_completion: Option<(Option<PreviewPresentation>, Result<(), String>)>,
    /// Pending raw fallback mapping request, resolved off the UI thread.
    raw_fallback: Option<RawFallbackPending>,
    /// One persistent worker for raw fallback mapping.
    raw_worker: Option<RawFallbackWorker>,
    /// Bumped by `clear()`, which project installation also calls. Pending
    /// pad-load requests remember this generation so a stale decode cannot
    /// land in a replacement project with reused track or pad IDs.
    clear_generation: u64,
    /// Tests exercise the real decode worker without opening a sound device.
    #[cfg(test)]
    test_stream_ready: bool,
}

impl Default for SamplePreviewer {
    fn default() -> Self {
        let shared = Arc::new(PreviewShared::default());
        shared.volume_bits.store(0.7_f32.to_bits(), Ordering::Relaxed);
        Self {
            stream: None,
            rate: 0,
            shared,
            loading: None,
            peaks: None,
            track: None,
            looping: false,
            stream_error: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            error: None,
            tempo: None,
            tempo_match: None,
            worker: None,
            current_cancel: None,
            last_completion: None,
            raw_fallback: None,
            raw_worker: None,
            clear_generation: 0,
            #[cfg(test)]
            test_stream_ready: false,
        }
    }
}

impl Drop for SamplePreviewer {
    fn drop(&mut self) {
        self.loading = None;
        if let Some(token) = self.current_cancel.take() {
            token.store(true, Ordering::Release);
        }
        if let Some(pending) = self.raw_fallback.take() {
            pending.cancel.store(true, Ordering::Release);
        }
        if let Some(worker) = &self.worker {
            worker.queue.shutdown();
        }
        if let Some(worker) = &self.raw_worker {
            worker.queue.shutdown();
        }
        // Dropping the workers cancels queued work and detaches their threads
        // without joining: closing Rusty must not wait on a blocking file
        // open/read in the audition or source threads.
        self.worker = None;
        self.raw_worker = None;
    }
}

impl SamplePreviewer {
    fn ensure_stream(&mut self) -> Result<(), String> {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        if self.stream.is_some() {
            return Ok(());
        }
        #[cfg(test)]
        if self.test_stream_ready {
            self.rate = 48_000;
            return Ok(());
        }
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or("no audio output for audition")?;
        let config = device.default_output_config().map_err(|e| e.to_string())?;
        if config.sample_format() != cpal::SampleFormat::F32 {
            return Err("audition needs a float output".into());
        }
        let channels = usize::from(config.channels()).max(1);
        let rate = config.sample_rate();
        let shared = Arc::clone(&self.shared);
        let stream_error = Arc::clone(&self.stream_error);
        let stream = device
            .build_output_stream(
                config.config(),
                move |data: &mut [f32], _| shared.render(data, channels),
                move |_error| {
                    stream_error.store(true, Ordering::Release);
                },
                None,
            )
            .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        self.rate = rate;
        self.stream = Some(stream);
        Ok(())
    }

    /// Start a named preview. The previous voice is stopped and its work
    /// cancelled before the new file is submitted to the single worker, so
    /// rapid clicks never layer two items or accumulate detached jobs.
    #[allow(clippy::too_many_arguments)]
    fn play_track(
        &mut self,
        path: PathBuf,
        source_pack_root: Option<PathBuf>,
        id: String,
        name: String,
        tempo_match: Option<TempoMatchRequest>,
        hint: PreviewSoundHint,
        presentation: Option<PreviewPresentation>,
    ) {
        self.stop();
        self.track = Some(PreviewTrack {
            id,
            name,
            path: path.clone(),
            source_pack_root: source_pack_root.clone(),
            presentation: presentation.clone(),
            hint,
        });
        self.tempo = None;
        self.tempo_match = None;
        self.peaks = None;
        if let Err(error) = self.ensure_stream() {
            let combined = combine_preview_error(error, &presentation, None);
            self.error = Some(combined.clone());
            if presentation.is_some() {
                self.last_completion = Some((presentation, Err(combined)));
            }
            return;
        }
        if self.worker.is_none() {
            match PreviewWorker::spawn() {
                Ok(worker) => self.worker = Some(worker),
                Err(error) => {
                    let combined = combine_preview_error(
                        format!("preview worker failed: {error}"),
                        &presentation,
                        None,
                    );
                    self.error = Some(combined.clone());
                    if presentation.is_some() {
                        self.last_completion = Some((presentation, Err(combined)));
                    }
                    return;
                }
            }
        }
        let rate = self.rate;
        let cancel = Arc::new(PreviewAtomicBool::new(false));
        let (sender, receiver) = mpsc::channel();
        let job = PreviewJob {
            path: path.clone(),
            source_pack_root,
            rate,
            tempo_match,
            cancel: Arc::clone(&cancel),
            result: sender,
        };
        self.loading = Some((path, receiver));
        self.current_cancel = Some(cancel);
        if let Some(worker) = &self.worker {
            worker.queue.submit(job);
        }
        self.error = None;
    }

    fn replay(&mut self, tempo_match: Option<TempoMatchRequest>) {
        let Some(track) = self.track.clone() else { return };
        self.play_track(
            track.path,
            track.source_pack_root,
            track.id,
            track.name,
            tempo_match,
            track.hint,
            track.presentation,
        );
    }

    fn stop(&mut self) {
        self.loading = None;
        self.last_completion = None;
        if let Some(token) = self.current_cancel.take() {
            token.store(true, Ordering::Release);
        }
        if let Some(worker) = &self.worker {
            worker.queue.cancel_current();
        }
        if let Some(pending) = self.raw_fallback.take() {
            pending.cancel.store(true, Ordering::Release);
        }
        if let Some(worker) = &self.raw_worker {
            worker.queue.cancel_current();
        }
        self.shared.stop();
    }

    /// Stop the previous audition and resolve a raw fallback mapping on the
    /// dedicated source worker. A newer request cancels the old one.
    fn start_raw_fallback(
        &mut self,
        library: Arc<ContentLibrary>,
        target: RawFallbackTarget,
        id: String,
        name: String,
        hint: PreviewSoundHint,
    ) {
        self.forget_item();
        if self.raw_worker.is_none() {
            match RawFallbackWorker::spawn() {
                Ok(worker) => self.raw_worker = Some(worker),
                Err(error) => {
                    self.error = Some(format!("preview worker failed: {error}"));
                    return;
                }
            }
        }
        let cancel = Arc::new(PreviewAtomicBool::new(false));
        let (sender, receiver) = mpsc::channel();
        let job = RawFallbackJob {
            library,
            target,
            cancel: Arc::clone(&cancel),
            result: sender,
        };
        let presentation = PreviewPresentation {
            loading_status: format!("resolving raw source for {name}"),
            playing_status: format!("playing raw preview for {name}"),
            failure_prefix: format!("{name}: raw preview lookup failed"),
            diagnostics: None,
        };
        self.raw_fallback = Some(RawFallbackPending {
            id,
            name,
            hint,
            receiver,
            cancel,
            presentation,
        });
        if let Some(worker) = &self.raw_worker {
            worker.queue.submit(job);
        }
        self.error = None;
    }

    fn is_resolving_raw(&self) -> bool {
        self.raw_fallback.is_some()
    }

    fn is_resolving_raw_id(&self, id: &str) -> bool {
        self.raw_fallback
            .as_ref()
            .is_some_and(|pending| pending.id == id)
    }

    fn poll_raw_fallback(
        &mut self,
    ) -> Option<(String, String, PreviewSoundHint, RawFallbackResult)> {
        let pending = self.raw_fallback.as_ref()?;
        let result = match pending.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => {
                RawFallbackResult::Error("preview source lookup stopped unexpectedly".into())
            }
        };
        let pending = self.raw_fallback.take().expect("checked above");
        Some((pending.id, pending.name, pending.hint, result))
    }

    /// Stop and forget the named item (project switch or a missing preview).
    fn clear(&mut self) {
        self.forget_item();
        self.clear_generation = self.clear_generation.wrapping_add(1);
    }

    /// Clear the player without marking a project replacement. Used when an
    /// individual preview has no generated file, so pending pad swaps keep
    /// their project generation.
    fn forget_item(&mut self) {
        self.stop();
        self.track = None;
        self.peaks = None;
        self.tempo = None;
        self.tempo_match = None;
    }

    /// Detected tempo of the auditioned file: `Some(None)` when the file has
    /// no clear tempo.
    fn tempo(&self) -> Option<Option<daw_engine::tempo::TempoEstimate>> {
        self.tempo.clone()
    }

    /// Source and project tempo of the last matched preview, if any.
    fn tempo_match(&self) -> Option<PreviewTempoMatch> {
        self.tempo_match
    }

    fn set_volume(&self, volume: f32) {
        self.shared.volume_bits.store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    fn set_loop(&mut self, looping: bool) {
        self.looping = looping;
        self.shared.looping.store(looping, Ordering::Relaxed);
    }

    fn loop_enabled(&self) -> bool {
        self.looping
    }

    fn track(&self) -> Option<&PreviewTrack> {
        self.track.as_ref()
    }

    fn is_playing(&self) -> bool {
        self.shared.playback.lock().unwrap().playing
    }

    fn is_loading(&self) -> bool {
        self.loading.is_some()
    }

    fn is_active(&self) -> bool {
        self.is_playing() || self.is_loading() || self.is_resolving_raw()
    }

    fn take_completion(&mut self) -> Option<(Option<PreviewPresentation>, Result<(), String>)> {
        self.last_completion.take()
    }

    /// Start playback once a decode finishes. Returns true while busy.
    fn poll(&mut self) -> bool {
        if self.stream_error.swap(false, Ordering::AcqRel) {
            let presentation = self
                .track
                .as_ref()
                .and_then(|track| track.presentation.clone())
                .or_else(|| {
                    self.raw_fallback
                        .as_ref()
                        .map(|pending| pending.presentation.clone())
                });
            self.stream = None;
            self.stop();
            let combined = combine_preview_error(
                "audio output stopped; press play to retry".into(),
                &presentation,
                None,
            );
            self.error = Some(combined.clone());
            if presentation.is_some() {
                self.last_completion = Some((presentation, Err(combined)));
            }
        }
        if let Some((path, receiver)) = &self.loading {
            let presentation = self
                .track
                .as_ref()
                .and_then(|track| track.presentation.clone());
            match receiver.try_recv() {
                Ok(Ok(decoded)) => {
                    let length = decoded.frames.len();
                    let old = std::mem::replace(&mut *self.shared.playback.lock().unwrap(), PreviewPlayback {
                        frames: Some(decoded.frames),
                        position: 0,
                        playing: true,
                    });
                    drop(old);
                    self.peaks = Some((path.clone(), decoded.peaks, length));
                    self.tempo = decoded.tempo;
                    self.tempo_match = decoded.matched;
                    self.loading = None;
                    self.current_cancel = None;
                    self.last_completion = Some((presentation, Ok(())));
                }
                Ok(Err(error)) => {
                    let combined = combine_preview_error(error, &presentation, self.error.take());
                    self.error = Some(combined.clone());
                    self.loading = None;
                    self.current_cancel = None;
                    self.last_completion = Some((presentation, Err(combined)));
                }
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => {
                    let combined = combine_preview_error(
                        "preview decoding stopped unexpectedly".into(),
                        &presentation,
                        self.error.take(),
                    );
                    self.error = Some(combined.clone());
                    self.loading = None;
                    self.current_cancel = None;
                    self.last_completion = Some((presentation, Err(combined)));
                }
            }
        }
        self.is_playing()
    }

    /// Playback position as a fraction of the auditioned file, including when
    /// stopped (0 at the start, 1 at the end).
    fn progress_fraction(&self) -> Option<f32> {
        let (_, _, length) = self.peaks.as_ref()?;
        let length = (*length).max(1) as f32;
        Some((self.shared.playback.lock().unwrap().position as f32 / length).clamp(0.0, 1.0))
    }

    /// Playback position as a fraction of the auditioned file.
    fn progress(&self) -> Option<f32> {
        self.progress_fraction()
    }
}

/// Decode one preview off the UI thread: bounded prefix, tempo analysis,
/// optional time-match to the running project, then waveform peaks.
#[cfg(test)]
fn decode_preview(
    path: &Path,
    rate: u32,
    tempo_match: Option<&TempoMatchRequest>,
) -> Result<PreviewDecoded, String> {
    let never = PreviewAtomicBool::new(false);
    decode_preview_job(path, rate, tempo_match, &never).map_err(|failure| match failure {
        PreviewFailure::Cancelled => "preview cancelled".into(),
        PreviewFailure::Message(message) => message,
    })
}

/// Bounded streaming fallback for known WAV PCM headers that Symphonia's
/// pinned parser rejects (for example VCSL's 20-byte PCM `fmt ` chunk).
/// It reads at most the 60-second preview prefix, checks cancellation between
/// chunks and delivers normal-rate frames through the same consumer callback.
fn skip_cancellable_bytes<R: std::io::Read>(
    reader: &mut R,
    mut remaining: u64,
    cancel: &PreviewAtomicBool,
) -> Result<bool, daw_engine::AudioLoadError> {
    use daw_engine::AudioLoadError;
    let mut buffer = [0_u8; 64 * 1024];
    while remaining > 0 {
        if preview_cancelled(cancel) {
            return Err(AudioLoadError::Decode("preview cancelled".into()));
        }
        let take = remaining.min(buffer.len() as u64) as usize;
        let read = reader.read(&mut buffer[..take])?;
        if read == 0 {
            return Ok(false);
        }
        remaining -= read as u64;
    }
    Ok(true)
}

fn wav_sample_from_bytes(
    tag: u16,
    width: usize,
    bytes: &[u8],
) -> Result<f32, daw_engine::AudioLoadError> {
    use daw_engine::AudioLoadError;
    Ok(match (tag, width) {
        (1, 1) => (f32::from(bytes[0]) - 128.0) / 128.0,
        (1, 2) => f32::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32768.0,
        (1, 3) => {
            (i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]) >> 8) as f32 / 8_388_608.0
        }
        (1, 4) => i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32
            / 2_147_483_648.0,
        (3, 4) => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        (3, 8) => f64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]) as f32,
        _ => {
            return Err(AudioLoadError::Decode(
                "wav: unsupported sample format".into(),
            ));
        }
    })
}

struct PlainWavResampler {
    resampler: rubato::FftFixedInOut<f32>,
    wave_in: Vec<Vec<f32>>,
    wave_out: Vec<Vec<f32>>,
    discard: usize,
    emitted: u64,
    output: Vec<StereoFrame>,
    pending: usize,
    chunk_in: usize,
}

impl PlainWavResampler {
    fn new(input_rate: u32, output_rate: u32) -> Result<Self, daw_engine::AudioLoadError> {
        use daw_engine::AudioLoadError;
        let resampler = rubato::FftFixedInOut::<f32>::new(
            input_rate as usize,
            output_rate as usize,
            4096,
            2,
        )
        .map_err(|_| AudioLoadError::InvalidSampleRate)?;
        let chunk_in = resampler.input_frames_next();
        let chunk_out = resampler.output_frames_next();
        let discard = resampler.output_delay();
        Ok(Self {
            resampler,
            wave_in: vec![vec![0.0_f32; chunk_in]; 2],
            wave_out: vec![vec![0.0_f32; chunk_out]; 2],
            discard,
            emitted: 0,
            output: Vec::with_capacity(chunk_out.max(4096)),
            pending: 0,
            chunk_in,
        })
    }

    fn push(&mut self, frame: StereoFrame) {
        self.wave_in[0][self.pending] = frame.left;
        self.wave_in[1][self.pending] = frame.right;
        self.pending += 1;
    }

    fn full(&self) -> bool {
        self.pending == self.chunk_in
    }

    fn process(
        &mut self,
        limit: u64,
        cancel: &PreviewAtomicBool,
        consume: &mut dyn FnMut(&[StereoFrame]) -> Result<(), daw_engine::AudioLoadError>,
    ) -> Result<(), daw_engine::AudioLoadError> {
        use daw_engine::AudioLoadError;
        if preview_cancelled(cancel) {
            return Err(AudioLoadError::Decode("preview cancelled".into()));
        }
        self.resampler
            .process_into_buffer(&self.wave_in, &mut self.wave_out, None)
            .map_err(|error| AudioLoadError::Decode(format!("resample: {error}")))?;
        if preview_cancelled(cancel) {
            return Err(AudioLoadError::Decode("preview cancelled".into()));
        }
        self.output.clear();
        for (&left, &right) in self.wave_out[0].iter().zip(&self.wave_out[1]) {
            if self.discard > 0 {
                self.discard -= 1;
            } else if self.emitted < limit {
                self.output.push(StereoFrame { left, right });
                self.emitted += 1;
            }
        }
        if !self.output.is_empty() {
            consume(&self.output)?;
        }
        if preview_cancelled(cancel) {
            return Err(AudioLoadError::Decode("preview cancelled".into()));
        }
        Ok(())
    }

    fn flush(
        &mut self,
        target: u64,
        cancel: &PreviewAtomicBool,
        consume: &mut dyn FnMut(&[StereoFrame]) -> Result<(), daw_engine::AudioLoadError>,
    ) -> Result<(), daw_engine::AudioLoadError> {
        use daw_engine::AudioLoadError;
        let mut iterations = 0_u64;
        while self.emitted < target {
            iterations += 1;
            if iterations > 1_000_000 {
                return Err(AudioLoadError::Decode(
                    "wav: resampler did not converge".into(),
                ));
            }
            if preview_cancelled(cancel) {
                return Err(AudioLoadError::Decode("preview cancelled".into()));
            }
            if self.pending == 0 {
                for channel in &mut self.wave_in {
                    channel.fill(0.0);
                }
            } else {
                for channel in &mut self.wave_in {
                    channel[self.pending..].fill(0.0);
                }
                self.pending = 0;
            }
            self.process(target, cancel, consume)?;
        }
        Ok(())
    }
}

/// Bounded streaming fallback for known WAV PCM headers that Symphonia's
/// pinned parser rejects (for example VCSL's 20-byte PCM `fmt ` chunk).
/// Formats are validated before allocation, conversion uses the same chunked
/// resampler workspace guard and checks cancellation during conversion.
fn decode_plain_wav_preview(
    mut file: std::fs::File,
    output_rate: u32,
    cancel: &PreviewAtomicBool,
    consume: &mut dyn FnMut(&[StereoFrame]) -> Result<(), daw_engine::AudioLoadError>,
) -> Result<(), daw_engine::AudioLoadError> {
    use daw_engine::AudioLoadError;
    use std::io::{Read as _, Seek as _, SeekFrom};

    if output_rate == 0 {
        return Err(AudioLoadError::InvalidSampleRate);
    }
    if preview_cancelled(cancel) {
        return Err(AudioLoadError::Decode("preview cancelled".into()));
    }
    file.seek(SeekFrom::Start(0))?;
    let mut reader = std::io::BufReader::new(file);
    let mut header = [0_u8; 12];
    reader
        .read_exact(&mut header)
        .map_err(|error| AudioLoadError::Decode(format!("wav header: {error}")))?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return Err(AudioLoadError::Decode("not a RIFF WAVE file".into()));
    }
    let max_frames = u64::from(output_rate) * MAX_PREVIEW_SECONDS as u64;
    let mut fmt: Option<(u16, usize, u32, usize)> = None;
    loop {
        if preview_cancelled(cancel) {
            return Err(AudioLoadError::Decode("preview cancelled".into()));
        }
        let mut chunk_header = [0_u8; 8];
        match reader.read_exact(&mut chunk_header) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(error) => {
                return Err(AudioLoadError::Decode(format!(
                    "wav chunk header: {error}"
                )));
            }
        }
        let id = [
            chunk_header[0],
            chunk_header[1],
            chunk_header[2],
            chunk_header[3],
        ];
        let size = u64::from(u32::from_le_bytes([
            chunk_header[4],
            chunk_header[5],
            chunk_header[6],
            chunk_header[7],
        ]));
        if id == *b"fmt " {
            let read_len = size.min(4096) as usize;
            let mut body = vec![0_u8; read_len];
            reader
                .read_exact(&mut body)
                .map_err(|error| AudioLoadError::Decode(format!("wav fmt: {error}")))?;
            if size > read_len as u64
                && !skip_cancellable_bytes(&mut reader, size - read_len as u64, cancel)?
            {
                return Err(AudioLoadError::Decode("wav: truncated fmt chunk".into()));
            }
            if size & 1 == 1 {
                let mut pad = [0_u8; 1];
                reader
                    .read_exact(&mut pad)
                    .map_err(|error| AudioLoadError::Decode(format!("wav fmt padding: {error}")))?;
            }
            if body.len() < 16 {
                return Err(AudioLoadError::Decode("wav: short fmt chunk".into()));
            }
            let u16_at = |at: usize| u16::from_le_bytes([body[at], body[at + 1]]);
            let u32_at = |at: usize| {
                u32::from_le_bytes([body[at], body[at + 1], body[at + 2], body[at + 3]])
            };
            let mut tag = u16_at(0);
            if tag == 0xFFFE && body.len() >= 26 {
                tag = u16_at(24);
            }
            fmt = Some((
                tag,
                usize::from(u16_at(2)),
                u32_at(4),
                usize::from(u16_at(14)),
            ));
            continue;
        }
        if id != *b"data" {
            let skip = size + (size & 1);
            if !skip_cancellable_bytes(&mut reader, skip, cancel)? {
                break;
            }
            continue;
        }
        let (tag, file_channels, input_rate, bits) =
            fmt.ok_or_else(|| AudioLoadError::Decode("wav: data before fmt".into()))?;
        if file_channels == 0 || file_channels > 2 {
            return Err(AudioLoadError::Decode("wav: unsupported channel count".into()));
        }
        if input_rate == 0 {
            return Err(AudioLoadError::InvalidSampleRate);
        }
        if bits == 0 || bits % 8 != 0 {
            return Err(AudioLoadError::Decode("wav: unsupported sample format".into()));
        }
        let width = bits / 8;
        if !matches!((tag, width), (1, 1..=4) | (3, 4 | 8)) {
            return Err(AudioLoadError::Decode("wav: unsupported sample format".into()));
        }
        daw_engine::audio_file::check_chunked_resampler_workspace(input_rate, output_rate)?;
        let frame_bytes = width * file_channels;
        let input_frames_needed = (max_frames
            .saturating_mul(u64::from(input_rate))
            .div_ceil(u64::from(output_rate)))
        .max(1);
        let mut remaining_bytes = size;
        let mut byte_buf = vec![0_u8; frame_bytes * 4096];
        let mut frames_read = 0_u64;
        let mut same_rate = Vec::<StereoFrame>::new();
        let mut resampler = if input_rate == output_rate {
            None
        } else {
            Some(PlainWavResampler::new(input_rate, output_rate)?)
        };
        'data: while remaining_bytes >= frame_bytes as u64 && frames_read < input_frames_needed {
            if preview_cancelled(cancel) {
                return Err(AudioLoadError::Decode("preview cancelled".into()));
            }
            let to_read = remaining_bytes.min(byte_buf.len() as u64) as usize;
            let aligned = to_read - (to_read % frame_bytes);
            if aligned == 0 {
                break;
            }
            match reader.read_exact(&mut byte_buf[..aligned]) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Err(AudioLoadError::Decode("wav: truncated data chunk".into()));
                }
                Err(error) => {
                    return Err(AudioLoadError::Decode(format!("wav data: {error}")));
                }
            }
            remaining_bytes -= aligned as u64;
            for frame in byte_buf[..aligned].chunks_exact(frame_bytes) {
                if frames_read >= input_frames_needed {
                    break 'data;
                }
                let left = wav_sample_from_bytes(tag, width, &frame[..width])?;
                let right = if file_channels > 1 {
                    wav_sample_from_bytes(tag, width, &frame[width..width * 2])?
                } else {
                    left
                };
                frames_read += 1;
                if let Some(resampler) = resampler.as_mut() {
                    if preview_cancelled(cancel) {
                        return Err(AudioLoadError::Decode("preview cancelled".into()));
                    }
                    resampler.push(StereoFrame { left, right });
                    if resampler.full() {
                        resampler.process(max_frames, cancel, consume)?;
                        resampler.pending = 0;
                        if resampler.emitted >= max_frames {
                            break 'data;
                        }
                    }
                } else {
                    same_rate.push(StereoFrame { left, right });
                    if same_rate.len() >= 4096 {
                        if preview_cancelled(cancel) {
                            return Err(AudioLoadError::Decode("preview cancelled".into()));
                        }
                        consume(&same_rate)?;
                        same_rate.clear();
                    }
                }
            }
        }
        if preview_cancelled(cancel) {
            return Err(AudioLoadError::Decode("preview cancelled".into()));
        }
        if frames_read < input_frames_needed && remaining_bytes != 0 {
            return Err(AudioLoadError::Decode("wav: truncated data chunk".into()));
        }
        if frames_read == 0 {
            return Err(AudioLoadError::Empty);
        }
        if let Some(resampler) = resampler.as_mut() {
            let target = (u128::from(frames_read) * u128::from(output_rate))
                .div_ceil(u128::from(input_rate))
                .min(u128::from(max_frames)) as u64;
            resampler.flush(target, cancel, consume)?;
        } else if !same_rate.is_empty() {
            consume(&same_rate)?;
        }
        if preview_cancelled(cancel) {
            return Err(AudioLoadError::Decode("preview cancelled".into()));
        }
        return Ok(());
    }
    Err(AudioLoadError::Decode("wav: no data chunk".into()))
}

/// Bounded, cancellable preview job. `decode_to_chunks` streams the file and
/// stops at the 60-second prefix, so a long source never spends memory/time
/// decoding and resampling its unusable tail. Cancellation is checked between
/// decode chunks, analysis chunks and warp render blocks.
#[cfg(test)]
fn decode_preview_job(
    path: &Path,
    rate: u32,
    tempo_match: Option<&TempoMatchRequest>,
    cancel: &PreviewAtomicBool,
) -> Result<PreviewDecoded, PreviewFailure> {
    if rate == 0 {
        return Err(PreviewFailure::message(
            "invalid file or project sample rate",
        ));
    }
    if preview_cancelled(cancel) {
        return Err(PreviewFailure::Cancelled);
    }
    let file = std::fs::File::open(path)
        .map_err(|error| PreviewFailure::message(daw_engine::AudioLoadError::Io(error)))?;
    decode_preview_job_from_file(&file, path, rate, tempo_match, cancel)
}

fn decode_preview_job_from_file(
    file: &std::fs::File,
    path: &Path,
    rate: u32,
    tempo_match: Option<&TempoMatchRequest>,
    cancel: &PreviewAtomicBool,
) -> Result<PreviewDecoded, PreviewFailure> {
    decode_preview_file_with(file, path, rate, tempo_match, cancel, || {})
}

/// Bounded, cancellable preview job. `decode_open_file_to_chunks` streams the
/// already-opened descriptor and the WAV fallback seeks that same open file,
/// so pathname replacement between decoder attempts cannot redirect playback.
fn decode_preview_file_with(
    file: &std::fs::File,
    path: &Path,
    rate: u32,
    tempo_match: Option<&TempoMatchRequest>,
    cancel: &PreviewAtomicBool,
    before_fallback: impl FnOnce(),
) -> Result<PreviewDecoded, PreviewFailure> {
    if rate == 0 {
        return Err(PreviewFailure::message("invalid file or project sample rate"));
    }
    if preview_cancelled(cancel) {
        return Err(PreviewFailure::Cancelled);
    }
    let max_frames = rate as usize * MAX_PREVIEW_SECONDS;
    let mut frames = Vec::<StereoFrame>::new();
    let decoded = {
        let limit_reached = std::cell::Cell::new(false);
        let delivered_any = std::cell::Cell::new(false);
        let mut consume = |chunk: &[StereoFrame]| -> Result<(), daw_engine::AudioLoadError> {
            if preview_cancelled(cancel) {
                return Err(daw_engine::AudioLoadError::Decode(
                    "preview cancelled".into(),
                ));
            }
            let remaining = max_frames.saturating_sub(frames.len());
            if remaining == 0 {
                limit_reached.set(true);
                return Err(daw_engine::AudioLoadError::TooLong);
            }
            let take = remaining.min(chunk.len());
            frames.extend_from_slice(&chunk[..take]);
            if take > 0 {
                delivered_any.set(true);
            }
            if frames.len() >= max_frames {
                limit_reached.set(true);
                return Err(daw_engine::AudioLoadError::TooLong);
            }
            Ok(())
        };
        let first_attempt = file
            .try_clone()
            .map_err(daw_engine::AudioLoadError::from)
            .and_then(|reader| {
                daw_engine::audio_file::decode_open_file_to_chunks(reader, path, rate, &mut consume)
            });
        match first_attempt {
            Ok(_count) => Ok(()),
            Err(daw_engine::AudioLoadError::TooLong) if limit_reached.get() => Ok(()),
            Err(_error)
                if !delivered_any.get()
                    && !preview_cancelled(cancel)
                    && path
                        .extension()
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("wav")) =>
            {
                before_fallback();
                if preview_cancelled(cancel) {
                    Err(daw_engine::AudioLoadError::Decode(
                        "preview cancelled".into(),
                    ))
                } else {
                    match file.try_clone() {
                        Err(error) => Err(daw_engine::AudioLoadError::from(error)),
                        Ok(fallback_file) => {
                            match decode_plain_wav_preview(
                                fallback_file,
                                rate,
                                cancel,
                                &mut consume,
                            ) {
                                Ok(()) => Ok(()),
                                Err(daw_engine::AudioLoadError::TooLong)
                                    if limit_reached.get() =>
                                {
                                    Ok(())
                                }
                                Err(fallback_error) => Err(fallback_error),
                            }
                        }
                    }
                }
            }
            Err(error) => Err(error),
        }
    };
    if preview_cancelled(cancel) {
        return Err(PreviewFailure::Cancelled);
    }
    match decoded {
        Ok(()) => {}
        Err(error) => return Err(PreviewFailure::message(error)),
    }
    if frames.is_empty() {
        return Err(PreviewFailure::message(
            "audio file contains no decodable audio frames",
        ));
    }
    let frames: Arc<[StereoFrame]> = frames.into();
    let (frames, tempo, matched) =
        prepare_preview_frames_cancellable(frames, rate, tempo_match, cancel)?;
    let peaks = native_sample_peaks(&frames);
    if preview_cancelled(cancel) {
        return Err(PreviewFailure::Cancelled);
    }
    Ok(PreviewDecoded {
        frames,
        peaks,
        tempo,
        matched,
    })
}

type PreparedPreview = (
    Arc<[StereoFrame]>,
    Option<Option<daw_engine::tempo::TempoEstimate>>,
    Option<PreviewTempoMatch>,
);

/// Measure tempo and, for a loop while the transport plays, time-stretch the
/// decoded frames to the project tempo. Pure apart from the engine's offline
/// warp worker, so focused tests exercise it without an audio device.
#[cfg(test)]
fn prepare_preview_frames(
    frames: Arc<[StereoFrame]>,
    rate: u32,
    request: Option<&TempoMatchRequest>,
) -> PreparedPreview {
    let never = PreviewAtomicBool::new(false);
    prepare_preview_frames_cancellable(frames, rate, request, &never)
        .expect("non-cancellable preview preparation cannot be cancelled")
}

fn prepare_preview_frames_cancellable(
    frames: Arc<[StereoFrame]>,
    rate: u32,
    request: Option<&TempoMatchRequest>,
    cancel: &PreviewAtomicBool,
) -> Result<PreparedPreview, PreviewFailure> {
    if preview_cancelled(cancel) {
        return Err(PreviewFailure::Cancelled);
    }
    let estimate = detect_preview_tempo_cancellable(&frames, rate, cancel)?;
    let Some(request) = request else {
        return Ok((frames, Some(estimate), None));
    };
    let is_loop = match request.loop_kind {
        Some(flag) => flag,
        None => frames.len() >= rate as usize * 2 && estimate.is_some(),
    };
    if !is_loop {
        return Ok((frames, Some(estimate), None));
    }
    let source_bpm = request
        .source_bpm
        .or_else(|| estimate.as_ref().map(|tempo| tempo.bpm))
        .filter(|bpm| bpm.is_finite() && *bpm > 20.0 && *bpm < 400.0);
    let Some(source_bpm) = source_bpm else {
        return Ok((frames, Some(estimate), None));
    };
    if !request.project_bpm.is_finite() || request.project_bpm <= 0.0 {
        return Ok((frames, Some(estimate), None));
    }
    let speed = request.project_bpm / source_bpm;
    if !(0.5..=2.0).contains(&speed) || (speed - 1.0).abs() < 0.005 {
        return Ok((frames, Some(estimate), None));
    }
    let max_frames = rate as usize * MAX_PREVIEW_SECONDS;
    let usable = ((max_frames as f64 * speed).floor() as usize)
        .max(1)
        .min(frames.len());
    let source: Arc<[StereoFrame]> = if usable < frames.len() {
        frames[..usable].to_vec().into()
    } else {
        frames.clone()
    };
    match tempo_match_frames_cancellable(source, rate, speed, cancel) {
        Ok(stretched) => Ok((
            stretched,
            Some(estimate),
            Some(PreviewTempoMatch {
                source_bpm,
                target_bpm: request.project_bpm,
                speed,
            }),
        )),
        Err(PreviewFailure::Cancelled) => Err(PreviewFailure::Cancelled),
        Err(PreviewFailure::Message(_)) => Ok((frames, Some(estimate), None)),
    }
}

/// Tempo analysis with a cancellation check between bounded chunks. When
/// cancelled, stop feeding the flux stream and discard the partial estimate.
fn detect_preview_tempo_cancellable(
    frames: &[StereoFrame],
    rate: u32,
    cancel: &PreviewAtomicBool,
) -> Result<Option<daw_engine::tempo::TempoEstimate>, PreviewFailure> {
    if preview_cancelled(cancel) {
        return Err(PreviewFailure::Cancelled);
    }
    let mut stopped_by_cancel = false;
    let estimate = daw_engine::tempo::detect_tempo_chunked(
        frames.chunks(PREVIEW_ANALYSIS_CHUNK).take_while(|_| {
            if preview_cancelled(cancel) {
                stopped_by_cancel = true;
                false
            } else {
                true
            }
        }),
        rate,
    );
    if stopped_by_cancel || preview_cancelled(cancel) {
        return Err(PreviewFailure::Cancelled);
    }
    Ok(estimate)
}

/// Time-stretch resident stereo frames with the merged offline warp voice
/// (daw-stretch), preserving pitch. Speed is source frames per output frame:
/// a 90 BPM loop played in a 120 BPM project uses 120 / 90 = 1.333.
fn tempo_match_frames_cancellable(
    source: Arc<[StereoFrame]>,
    rate: u32,
    speed: f64,
    cancel: &PreviewAtomicBool,
) -> Result<Arc<[StereoFrame]>, PreviewFailure> {
    if preview_cancelled(cancel) {
        return Err(PreviewFailure::Cancelled);
    }
    if !speed.is_finite() || !(0.5..=2.0).contains(&speed) {
        return Err(PreviewFailure::message(
            "tempo match speed is outside the preview range",
        ));
    }
    if source.is_empty() || rate == 0 {
        return Ok(source);
    }
    let output_frames = ((source.len() as f64) / speed).round().max(1.0) as u64;
    let placement = daw_engine::LaneClipPlacement {
        start_frame: 0,
        end_frame: output_frames,
        source_offset_frames: 0,
        gain: 1.0,
        fade_in_frames: 0,
        fade_out_frames: 0,
        crossfade_frames: 0,
        crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
        play: daw_engine::ClipPlayback::NORMAL,
    };
    let params = daw_engine::WarpParams {
        speed,
        semitones: 0.0,
        accurate_pitch: false,
        seed: 0x460,
        tonality_hz: 0.0,
    };
    let voice = daw_engine::WarpedLaneClip::new(
        placement,
        source,
        rate,
        params,
        daw_engine::WarpMode::Offline,
        0,
    )
    .map_err(PreviewFailure::message)?;
    if preview_cancelled(cancel) {
        return Err(PreviewFailure::Cancelled);
    }
    let mut builder = GraphBuilder::new(rate);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::prepared_clip_lane(vec![daw_engine::LaneClipSource::Warped(Box::new(voice))]),
        ))
        .add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let graph = builder
        .build()
        .map_err(|error| PreviewFailure::message(format!("preview warp graph: {error:?}")))?;
    if preview_cancelled(cancel) {
        return Err(PreviewFailure::Cancelled);
    }
    let mut pcm = Vec::with_capacity(output_frames as usize * 2);
    let rendered = daw_engine::offline::render_offline(graph, output_frames, &[], |chunk| {
        if preview_cancelled(cancel) {
            return Err("preview cancelled");
        }
        pcm.extend_from_slice(chunk);
        Ok::<(), &'static str>(())
    });
    if preview_cancelled(cancel) {
        return Err(PreviewFailure::Cancelled);
    }
    rendered.map_err(PreviewFailure::message)?;
    let mut frames = Vec::with_capacity(pcm.len() / 2);
    for pair in pcm.chunks_exact(2) {
        frames.push(StereoFrame {
            left: pair[0],
            right: pair[1],
        });
    }
    Ok(frames.into())
}

// ------------------------------------------------------------------ multisample cache

enum MultiSlot {
    /// Waiting its turn: one instrument decodes at a time.
    Queued,
    Loading(mpsc::Receiver<Result<MultiSampleSet, String>>, Arc<LoadProgress>),
    Ready(Arc<MultiSampleSet>),
    Failed(String),
}

/// Loads factory instruments one at a time under one shared memory budget.
///
/// A request is queued, the worker reserves the instrument's decoded size
/// before it decodes anything, and the reservation is replaced by the measured
/// size afterwards. Over-budget and failed loads leave no slot holding memory,
/// and the track keeps whatever it was playing. Instruments no track uses any
/// more are dropped (queued ones cancelled, an in-flight one discarded on
/// arrival), so a late result can never take the place of a newer choice.
struct MultiSampleCache {
    slots: HashMap<SampleRef, MultiSlot>,
    queue: std::collections::VecDeque<SampleRef>,
    budget: Arc<std::sync::Mutex<LoadBudget>>,
    abandoned: HashSet<SampleRef>,
}

impl Default for MultiSampleCache {
    fn default() -> Self {
        Self::with_budget(LoadBudget::detect())
    }
}

/// Status of one MULTI-SAMPLER instrument for the UI.
enum MultiStatus {
    Loading(usize, usize),
    Ready(Arc<MultiSampleSet>),
    Failed(String),
}

fn sfz_location(sfz: &SampleRef) -> Option<(PathBuf, Option<PathBuf>)> {
    match sfz {
        SampleRef::Content { pack, .. } => {
            let path = sfz.file_path()?;
            Some((path, content_root().map(|root| root.join(pack))))
        }
        SampleRef::File { path } => Some((path.clone(), None)),
        SampleRef::Factory { .. } => None,
    }
}

/// Conservative decoded-size estimate for an SFZ that the recorded catalogue
/// does not know, from the sizes of the sample files it names (WAV is stored
/// as 16-bit, so its file size is the decoded size; compressed formats expand).
fn estimate_sfz_decoded_bytes(path: &Path) -> Result<u64, String> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut include = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
    let parsed = daw_core::sfz::parse_sfz(&text, &mut include).map_err(|e| e.to_string())?;
    let mut names: Vec<&str> = parsed.regions.iter()
        .filter(|r| r.lochan <= 1 && r.hichan >= 1)
        .map(|r| r.sample.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    let mut total = 0u64;
    for name in names {
        // A missing file is reported by the decoder; it adds nothing here.
        let Ok(meta) = std::fs::metadata(dir.join(name)) else { continue };
        let factor = match Path::new(name).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
            Some("wav") => 1,
            Some("flac") => 3,
            _ => 12,
        };
        total = total.saturating_add(meta.len().saturating_mul(factor));
    }
    Ok(total)
}

fn budget_key(sfz: &SampleRef) -> String {
    format!("{sfz:?}")
}

impl MultiSampleCache {
    fn with_budget(budget: LoadBudget) -> Self {
        Self {
            slots: HashMap::new(),
            queue: Default::default(),
            budget: Arc::new(std::sync::Mutex::new(budget)),
            abandoned: HashSet::new(),
        }
    }

    /// Decoded bytes currently reserved or held, and the budget.
    fn budget_use(&self) -> (u64, u64) {
        self.budget.lock().map_or((0, 0), |b| (b.in_use(), b.limit()))
    }

    fn request(&mut self, sfz: &SampleRef) {
        if self.slots.contains_key(sfz) {
            self.abandoned.remove(sfz);
            return;
        }
        if sfz_location(sfz).is_none() {
            self.slots.insert(sfz.clone(), MultiSlot::Failed("not an sfz file".into()));
            return;
        }
        self.slots.insert(sfz.clone(), MultiSlot::Queued);
        self.queue.push_back(sfz.clone());
        self.pump();
    }

    /// Start the next queued load when none is running.
    fn pump(&mut self) {
        if self.slots.values().any(|slot| matches!(slot, MultiSlot::Loading(..))) {
            return;
        }
        while let Some(sfz) = self.queue.pop_front() {
            if !matches!(self.slots.get(&sfz), Some(MultiSlot::Queued)) {
                continue; // cancelled while waiting
            }
            let Some((path, boundary)) = sfz_location(&sfz) else { continue };
            let estimate = match &sfz {
                SampleRef::Content { pack, path } => {
                    RecordedCatalogue::embedded().get(pack, path).map(|patch| patch.decoded_bytes)
                }
                _ => None,
            };
            let progress = Arc::new(LoadProgress::default());
            let (sender, receiver) = mpsc::channel();
            let job_progress = Arc::clone(&progress);
            let budget = Arc::clone(&self.budget);
            let key = budget_key(&sfz);
            let spawned = std::thread::Builder::new().name("rusty-sfz-load".into()).spawn(move || {
                let _ = sender.send(load_within_budget(&path, boundary.as_deref(), &job_progress, &budget, &key, estimate));
            });
            let slot = match spawned {
                Ok(_) => MultiSlot::Loading(receiver, progress),
                Err(error) => MultiSlot::Failed(error.to_string()),
            };
            self.slots.insert(sfz, slot);
            return;
        }
    }

    fn settle(&mut self, sfz: &SampleRef, result: Result<MultiSampleSet, String>) {
        if self.abandoned.remove(sfz) {
            self.slots.remove(sfz);
            self.release(sfz);
            return;
        }
        self.slots.insert(sfz.clone(), match result {
            Ok(set) => MultiSlot::Ready(Arc::new(set)),
            Err(error) => MultiSlot::Failed(error),
        });
    }

    fn release(&self, sfz: &SampleRef) {
        if let Ok(mut budget) = self.budget.lock() {
            budget.release(&budget_key(sfz));
        }
    }

    /// Block until the running load finishes, then start the next.
    fn wait_loading(&mut self) {
        let running = self.slots.iter().find_map(|(key, slot)| match slot {
            MultiSlot::Loading(..) => Some(key.clone()),
            _ => None,
        });
        if let Some(key) = running
            && let Some(MultiSlot::Loading(receiver, _)) = self.slots.get(&key)
        {
            let result = receiver.recv().unwrap_or_else(|_| Err("loader stopped".into()));
            self.settle(&key, result);
        }
        self.pump();
    }

    fn get(&mut self, sfz: &SampleRef, wait: bool) -> Option<Arc<MultiSampleSet>> {
        self.request(sfz);
        while wait && matches!(self.slots.get(sfz), Some(MultiSlot::Queued | MultiSlot::Loading(..))) {
            self.wait_loading();
        }
        match self.slots.get(sfz)? {
            MultiSlot::Ready(set) => Some(Arc::clone(set)),
            _ => None,
        }
    }

    fn status(&self, sfz: &SampleRef) -> MultiStatus {
        match self.slots.get(sfz) {
            Some(MultiSlot::Ready(set)) => MultiStatus::Ready(Arc::clone(set)),
            Some(MultiSlot::Failed(error)) => MultiStatus::Failed(error.clone()),
            Some(MultiSlot::Loading(_, progress)) => MultiStatus::Loading(
                progress.done.load(Ordering::Relaxed),
                progress.total.load(Ordering::Relaxed),
            ),
            Some(MultiSlot::Queued) | None => MultiStatus::Loading(0, 0),
        }
    }

    fn poll(&mut self) -> (bool, bool) {
        let mut loaded = false;
        let finished: Vec<(SampleRef, Result<MultiSampleSet, String>)> = self.slots.iter()
            .filter_map(|(key, slot)| {
                let MultiSlot::Loading(receiver, _) = slot else { return None };
                match receiver.try_recv() {
                    Ok(result) => Some((key.clone(), result)),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => Some((key.clone(), Err("loader stopped".into()))),
                }
            })
            .collect();
        for (key, result) in finished {
            loaded |= result.is_ok() && !self.abandoned.contains(&key);
            self.settle(&key, result);
        }
        self.pump();
        let busy = self.slots.values().any(|slot| matches!(slot, MultiSlot::Queued | MultiSlot::Loading(..)));
        (loaded, busy)
    }

    /// Drop instruments no track uses any more, to free their memory. Queued
    /// ones are cancelled; a running decode is discarded when it finishes.
    fn retain(&mut self, used: &[SampleRef]) {
        let unused: Vec<SampleRef> = self.slots.keys().filter(|key| !used.contains(key)).cloned().collect();
        for key in unused {
            if matches!(self.slots.get(&key), Some(MultiSlot::Loading(..))) {
                self.abandoned.insert(key);
            } else {
                self.slots.remove(&key);
                self.release(&key);
            }
        }
    }
}

/// Reserve the instrument's decoded size, decode it, then swap the estimate
/// for the measured size. Any refusal or failure releases the reservation.
fn load_within_budget(
    path: &Path,
    boundary: Option<&Path>,
    progress: &LoadProgress,
    budget: &std::sync::Mutex<LoadBudget>,
    key: &str,
    catalogue_estimate: Option<u64>,
) -> Result<MultiSampleSet, String> {
    let reserve = |bytes: u64| -> Result<(), String> {
        budget.lock().map_err(|_| "memory budget unavailable".to_string())?
            .try_reserve(key, bytes).map_err(|error| error.to_string())
    };
    let estimate = match catalogue_estimate {
        Some(bytes) => bytes,
        None => estimate_sfz_decoded_bytes(path)?,
    };
    reserve(estimate)?;
    let outcome = load_multisample(path, boundary, progress)
        .and_then(|set| reserve(set.memory_bytes as u64).map(|()| set));
    if outcome.is_err() && let Ok(mut budget) = budget.lock() {
        budget.release(key);
    }
    outcome
}

/// "piano_keys" -> "piano keys" (catalogue families), other names unchanged.
/// What to tell the user when a track names a pack that is not installed. The
/// saved reference stays in the project; nothing else is substituted.
fn missing_pack_notice(pack: &str, sfz_path: &str) -> String {
    let size = RecordedCatalogue::embedded().get(pack, sfz_path)
        .map_or(String::new(), |patch| format!(" (about {:.0} MB of audio)", patch.decoded_bytes as f64 / 1e6));
    format!(
        "the pack \"{pack}\" is not installed{size}. this track keeps its reference and stays silent until you install it: \
python3 tools/content/rusty_content.py build {pack}  (sources are listed in CONTENT_SOURCES.json), then reopen the project."
    )
}

fn row_index_key(row: FactoryRow) -> (u8, u16, u32) {
    match row {
        FactoryRow::Instrument(p, i) => (0, p, u32::from(i)),
        FactoryRow::Kit(p, k) => (1, p, u32::from(k)),
        FactoryRow::Sound(p, a) => (2, p, a),
    }
}

fn family_label(family: &str) -> String {
    family.replace('_', " ")
}

fn project_multisamplers(project: &Project) -> Vec<SampleRef> {
    let mut samples = Vec::new();
    let mut collect = |device: &BuiltinInstrument| {
        samples.extend(device.multisampler.as_ref().and_then(|state| state.sfz.clone()));
    };
    for track in &project.tracks {
        track.instrument.iter().for_each(&mut collect);
        for rack in &track.racks {
            rack.visit_native_instruments(&mut collect);
        }
    }
    samples
}

// ------------------------------------------------------------------ browser state

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FactoryKind {
    All,
    /// Verified recorded instruments only (the flagship entry, 400-B).
    Real,
    Instruments,
    Kits,
    OneShots,
    Loops,
    Favourites,
    Recent,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FactoryLicence {
    Any,
    Cc0,
    By,
    BySa,
}

impl FactoryLicence {
    fn accepts(self, id: &str) -> bool {
        match self {
            Self::Any => true,
            Self::Cc0 => id == "CC0-1.0",
            Self::By => id.starts_with("CC-BY-") && !id.starts_with("CC-BY-SA"),
            Self::BySa => id.starts_with("CC-BY-SA"),
        }
    }
}

/// A row the factory list can show.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FactoryRow {
    Instrument(u16, u16),
    Kit(u16, u16),
    Sound(u16, u32),
}

type FactoryLoad = (ContentLibrary, f64, PreviewManifest, Option<String>);

struct FactoryUi {
    library: Option<Arc<ContentLibrary>>,
    /// Generated preview manifest (empty when the install has no previews).
    previews: Option<Arc<PreviewManifest>>,
    /// Why an existing preview manifest could not be read. A missing manifest
    /// is just "not generated yet"; this is a broken preview install path.
    preview_error: Option<String>,
    loading: Option<mpsc::Receiver<FactoryLoad>>,
    index_ms: f64,
    kind: FactoryKind,
    licence: FactoryLicence,
    family: Option<String>,
    pack: Option<String>,
    rows: Vec<FactoryRow>,
    rows_key: String,
    selected: Option<FactoryRow>,
    favourites: BTreeSet<String>,
    recent: Vec<String>,
    previewer: SamplePreviewer,
    volume: f32,
    show_credits: bool,
    credits_text: Option<String>,
}

impl Default for FactoryUi {
    fn default() -> Self {
        let (favourites, recent) = load_factory_prefs();
        Self {
            library: None,
            previews: None,
            preview_error: None,
            loading: None,
            index_ms: 0.0,
            kind: FactoryKind::Real,
            licence: FactoryLicence::Any,
            family: None,
            pack: None,
            rows: Vec::new(),
            rows_key: String::new(),
            selected: None,
            favourites,
            recent,
            previewer: SamplePreviewer::default(),
            volume: 0.7,
            show_credits: false,
            credits_text: None,
        }
    }
}

fn factory_prefs_path() -> Option<PathBuf> {
    content_root()?.parent().map(|dir| dir.join("factory-browser.json"))
}

fn load_factory_prefs() -> (BTreeSet<String>, Vec<String>) {
    let Some(path) = factory_prefs_path() else { return Default::default() };
    let Ok(text) = fs::read_to_string(path) else { return Default::default() };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else { return Default::default() };
    let list = |key: &str| -> Vec<String> {
        value[key]
            .as_array()
            .map(|items| items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default()
    };
    (list("favourites").into_iter().collect(), list("recent"))
}

/// Read the preview manifest without hiding a broken existing file behind the
/// same empty state as a missing manifest. No manifest yet is normal before
/// previews are generated; an unreadable manifest is a broken install path.
fn load_preview_manifest(root: &Path) -> (PreviewManifest, Option<String>) {
    let path = daw_core::preview::manifest_path(root);
    match PreviewManifest::load(root) {
        Ok(manifest) => (manifest, None),
        Err(error) => match std::fs::symlink_metadata(&path) {
            Ok(_) => (PreviewManifest::default(), Some(error)),
            Err(err) if err.kind() == ErrorKind::NotFound => (PreviewManifest::default(), None),
            Err(err) => (
                PreviewManifest::default(),
                Some(format!("{error}; manifest metadata: {err}")),
            ),
        },
    }
}

impl FactoryUi {
    fn save_prefs(&self) {
        let Some(path) = factory_prefs_path() else { return };
        let value = serde_json::json!({
            "favourites": self.favourites.iter().collect::<Vec<_>>(),
            "recent": self.recent,
        });
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, value.to_string()).is_ok() {
            let _ = fs::rename(tmp, path);
        }
    }

    fn start_loading(&mut self) {
        let Some(root) = content_root() else { return };
        let (sender, receiver) = mpsc::channel();
        let _ = std::thread::Builder::new().name("rusty-content-index".into()).spawn(move || {
            let started = std::time::Instant::now();
            let library = ContentLibrary::load(&root);
            let (previews, preview_error) = load_preview_manifest(&root);
            let _ = sender.send((
                library,
                started.elapsed().as_secs_f64() * 1000.0,
                previews,
                preview_error,
            ));
        });
        self.loading = Some(receiver);
    }

    fn poll(&mut self) -> bool {
        if self.library.is_none() && self.loading.is_none() {
            self.start_loading();
        }
        if let Some(receiver) = &self.loading {
            match receiver.try_recv() {
                Ok((library, ms, previews, preview_error)) => {
                    self.library = Some(Arc::new(library));
                    self.previews = Some(Arc::new(previews));
                    self.preview_error = preview_error;
                    self.index_ms = ms;
                    self.loading = None;
                    self.rows_key.clear();
                }
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => self.loading = None,
            }
        }
        false
    }

    fn remember(&mut self, id: &str) {
        self.recent.retain(|existing| existing != id);
        self.recent.insert(0, id.to_string());
        self.recent.truncate(40);
        self.save_prefs();
    }

    /// The generated preview record for a stable factory id, if present.
    fn preview_item(&self, id: &str) -> Option<&PreviewItem> {
        self.previews.as_ref()?.item(id)
    }

    /// Resolve a preview record's file against the content root. The manifest
    /// path is validated by `PreviewManifest::item_path`.
    fn preview_file(&self, item: &PreviewItem) -> Option<PathBuf> {
        let root = &self.library.as_ref()?.root;
        self.previews.as_ref()?.item_path(root, item)
    }

    /// Classify the generated preview record for one id so callers can play a
    /// ready file without touching raw fallback mapping.
    fn generated_preview_state(&self, id: &str) -> GeneratedPreviewState {
        let Some(item) = self.preview_item(id) else {
            return GeneratedPreviewState::Absent;
        };
        if item.silent {
            return GeneratedPreviewState::Problem(
                "preview is marked silent; regenerate previews".into(),
            );
        }
        match self.preview_file(item) {
            Some(path) if path.is_file() => GeneratedPreviewState::Ready(path),
            Some(path) => GeneratedPreviewState::MissingFile(path),
            None => GeneratedPreviewState::Problem(
                "preview manifest path is invalid; regenerate previews".into(),
            ),
        }
    }

    /// Recompute the visible rows when the query or a filter changed.
    fn refresh_rows(&mut self, query: &str) {
        let key = format!("{query}|{:?}|{:?}|{:?}|{:?}|{}", self.kind, self.licence, self.family, self.pack,
            self.favourites.len() + self.recent.len() * 1000);
        if key == self.rows_key {
            return;
        }
        self.rows_key = key;
        self.rows.clear();
        let Some(library) = self.library.clone() else { return };
        let words: Vec<&str> = query.split_whitespace().collect();
        let matches = |text: &str| {
            let text = text.to_lowercase();
            words.iter().all(|word| text.contains(word))
        };
        for (p, pack) in library.packs.iter().enumerate() {
            let m = &pack.manifest;
            if self.pack.as_ref().is_some_and(|id| id != &m.id) || !self.licence.accepts(&m.license.id) {
                continue;
            }
            let pack_text = format!("{} {} {}", m.name, m.category, m.publisher);
            if self.kind == FactoryKind::Real {
                let catalogue = RecordedCatalogue::embedded();
                for (i, inst) in m.instruments.iter().enumerate() {
                    let Some(patch) = catalogue.get(&m.id, &inst.sfz).filter(|patch| patch.accepted) else { continue };
                    if self.family.as_ref().is_none_or(|f| f == &patch.family)
                        && matches(&format!("{} {} {} {pack_text}", inst.name, patch.patch_name, family_label(&patch.family)))
                    {
                        self.rows.push(FactoryRow::Instrument(p as u16, i as u16));
                    }
                }
            }
            if matches!(self.kind, FactoryKind::All | FactoryKind::Instruments) {
                for (i, inst) in m.instruments.iter().enumerate() {
                    if self.family.as_ref().is_none_or(|f| f == &inst.family)
                        && matches(&format!("{} {} {pack_text}", inst.name, inst.family))
                    {
                        self.rows.push(FactoryRow::Instrument(p as u16, i as u16));
                    }
                }
            }
            if matches!(self.kind, FactoryKind::All | FactoryKind::Kits) {
                for (k, kit) in m.kits.iter().enumerate() {
                    if self.family.as_ref().is_none_or(|f| f == "Drums")
                        && matches(&format!("{} kit drums {pack_text}", kit.name))
                    {
                        self.rows.push(FactoryRow::Kit(p as u16, k as u16));
                    }
                }
            }
        }
        if !matches!(self.kind, FactoryKind::Instruments | FactoryKind::Kits | FactoryKind::Real) {
            for (p, pack) in library.packs.iter().enumerate() {
                let m = &pack.manifest;
                if self.pack.as_ref().is_some_and(|id| id != &m.id) || !self.licence.accepts(&m.license.id) {
                    continue;
                }
                for (a, asset) in pack.assets.iter().enumerate() {
                    if asset.kind == "zone" || asset.duplicate_of.is_some() {
                        continue; // zones belong to instruments; duplicates shown once
                    }
                    let kind_ok = match self.kind {
                        FactoryKind::OneShots => asset.kind == "one-shot",
                        FactoryKind::Loops => asset.kind == "loop",
                        FactoryKind::Favourites => self.favourites.contains(&asset.id),
                        FactoryKind::Recent => self.recent.contains(&asset.id),
                        _ => true,
                    };
                    if kind_ok
                        && self.family.as_ref().is_none_or(|f| f == &asset.family)
                        && (words.is_empty()
                            || matches(&format!("{} {} {} {} {}", asset.name, asset.family,
                                asset.tags.join(" "), asset.path, m.name)))
                    {
                        self.rows.push(FactoryRow::Sound(p as u16, a as u32));
                    }
                }
            }
            if self.kind == FactoryKind::Recent {
                let order: HashMap<&str, usize> =
                    self.recent.iter().enumerate().map(|(i, id)| (id.as_str(), i)).collect();
                self.rows.sort_by_key(|row| match row {
                    FactoryRow::Sound(p, a) => order
                        .get(library.packs[*p as usize].assets[*a as usize].id.as_str())
                        .copied()
                        .unwrap_or(usize::MAX),
                    _ => 0,
                });
            }
        }
    }
}

fn row_pack(library: &ContentLibrary, row: FactoryRow) -> &InstalledPack {
    let p = match row {
        FactoryRow::Instrument(p, _) | FactoryRow::Kit(p, _) | FactoryRow::Sound(p, _) => p,
    };
    &library.packs[p as usize]
}

/// Acceptance gate for instrument rows, used before either the generated
/// preview or the raw fallback is considered.
fn instrument_preview_gate(pack_id: &str, sfz: &str) -> Result<(), String> {
    match RecordedCatalogue::embedded().get(pack_id, sfz) {
        Some(patch) if patch.accepted => Ok(()),
        Some(patch) => {
            if patch.reasons.is_empty() {
                Err("not accepted by the recorded catalogue".into())
            } else {
                Err(format!(
                    "not accepted by the recorded catalogue: {}",
                    patch.reasons.join("; ")
                ))
            }
        }
        None => Err("not in the recorded catalogue".into()),
    }
}

/// The state of a generated preview record for one row. Kept separate from
/// playback so callers can resolve generated previews before doing any raw
/// mapping work.
#[derive(Clone, Debug, PartialEq, Eq)]
enum GeneratedPreviewState {
    Ready(PathBuf),
    MissingFile(PathBuf),
    Problem(String),
    Absent,
}

fn generated_preview_failure_messages(state: &GeneratedPreviewState) -> Vec<String> {
    match state {
        GeneratedPreviewState::MissingFile(path) => vec![format!(
            "preview file is missing: {} (the manifest points to a file that is not installed; regenerate or reinstall previews)",
            path.display()
        )],
        GeneratedPreviewState::Problem(reason) => vec![reason.clone()],
        GeneratedPreviewState::Ready(_) | GeneratedPreviewState::Absent => Vec::new(),
    }
}

fn raw_fallback_presentation(
    name: &str,
    generated: &GeneratedPreviewState,
    manifest_error: Option<&str>,
) -> PreviewPresentation {
    let (note, mut diagnostics) = match generated {
        GeneratedPreviewState::MissingFile(_) => (
            "preview file missing",
            generated_preview_failure_messages(generated),
        ),
        GeneratedPreviewState::Problem(_) => (
            "generated preview unavailable",
            generated_preview_failure_messages(generated),
        ),
        _ => ("no generated preview", Vec::new()),
    };
    let mut status_note = note.to_string();
    if let Some(error) = manifest_error {
        diagnostics.push(format!("preview manifest is unreadable: {error}"));
        status_note.push_str(" · preview manifest unreadable");
    }
    PreviewPresentation {
        loading_status: format!("loading raw preview for {name} · {status_note}"),
        playing_status: format!("playing raw preview for {name} · {status_note}"),
        failure_prefix: format!("{name}: {status_note}, raw preview failed"),
        diagnostics: (!diagnostics.is_empty()).then(|| diagnostics.join("; ")),
    }
}

fn combine_preview_error(
    raw: String,
    presentation: &Option<PreviewPresentation>,
    existing: Option<String>,
) -> String {
    let mut parts = vec![raw];
    let diagnostics = presentation
        .as_ref()
        .and_then(|presentation| presentation.diagnostics.clone());
    for candidate in diagnostics.into_iter().chain(existing) {
        if !candidate.is_empty() && !parts.iter().any(|part| part.contains(&candidate)) {
            parts.push(candidate);
        }
    }
    parts.join("; ")
}

fn generated_preview_presentation(name: &str) -> PreviewPresentation {
    PreviewPresentation {
        loading_status: format!("loading preview for {name}"),
        playing_status: format!("playing preview for {name}"),
        failure_prefix: format!("{name}: preview playback failed"),
        diagnostics: None,
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else {
        format!("{:.0} MB", bytes as f64 / 1e6)
    }
}

/// The drum rack a factory kit describes. Pads keep the kit's GM notes; a
/// kit pad outside the 16 pads goes to the first free one.
fn drum_rack_from_content_kit(pack: &str, kit: &daw_core::content::KitDef) -> DrumRackState {
    let mut rack = DrumRackState {
        kit: Some(kit.name.clone()),
        ..DrumRackState::default()
    };
    let mut pending = Vec::new();
    for pad in &kit.pads {
        let sample = SampleRef::Content { pack: pack.to_string(), path: pad.path.clone() };
        match rack.pad_for_note(pad.note) {
            Some(index) if rack.pads[index].sample.is_none() => {
                rack.pads[index].sample = Some(sample);
                rack.pads[index].choke = pad.choke;
            }
            _ => pending.push((sample, pad.choke)),
        }
    }
    for (sample, choke) in pending {
        if let Some(free) = rack.pads.iter_mut().find(|pad| pad.sample.is_none()) {
            free.sample = Some(sample);
            free.choke = choke;
        }
    }
    rack
}

/// Every factory file a project uses, as `(pack id, path)`.
fn project_content_refs(project: &Project) -> BTreeSet<(String, String)> {
    let mut used = BTreeSet::new();
    let root = content_root();
    fn add(used: &mut BTreeSet<(String, String)>, sample: &SampleRef) {
        if let SampleRef::Content { pack, path } = sample {
            used.insert((pack.clone(), path.clone()));
        }
    }
    for track in &project.tracks {
        if let Some(instrument) = &track.instrument {
            if let Some(rack) = &instrument.drum_rack {
                rack.pads.iter().filter_map(|p| p.sample.as_ref()).for_each(|s| add(&mut used, s));
            }
            if let Some(sample) = instrument.sampler.as_ref().and_then(|s| s.sample.as_ref()) {
                add(&mut used, sample);
            }
            if let Some(sfz) = instrument.multisampler.as_ref().and_then(|m| m.sfz.as_ref()) {
                add(&mut used, sfz);
            }
        }
        // Audio clips store a file path; recognise ones inside the content root.
        if let Some(root) = &root {
            for clip in &track.clips {
                if let ClipKind::Audio(audio) = &clip.kind
                    && let Ok(rel) = audio.source.strip_prefix(root)
                {
                    let mut parts = rel.components();
                    if let Some(pack) = parts.next() {
                        used.insert((
                            pack.as_os_str().to_string_lossy().into_owned(),
                            parts.as_path().to_string_lossy().replace('\\', "/"),
                        ));
                    }
                }
            }
        }
    }
    used
}

/// Plain-text credits for the factory content a project uses.
fn project_credits(project: &Project, library: &ContentLibrary) -> String {
    let used = project_content_refs(project);
    if used.is_empty() {
        return "this project uses no factory library sounds.".into();
    }
    let mut packs: BTreeMap<&str, usize> = BTreeMap::new();
    for (pack, _) in &used {
        *packs.entry(pack.as_str()).or_default() += 1;
    }
    let mut out = String::from("sounds from the rusty factory library used in this project:\n\n");
    let mut sharealike = false;
    for (id, count) in packs {
        match library.pack(id) {
            Some(pack) => {
                let m = &pack.manifest;
                sharealike |= m.license.sharealike;
                out.push_str(&format!("- {} ({} file{}). {}\n", m.name, count,
                    if count == 1 { "" } else { "s" }, m.attribution));
                if !m.license.attribution_required {
                    out.push_str("  (public domain dedication; credit is voluntary.)\n");
                }
            }
            None => out.push_str(&format!("- {id} ({count} files): pack not installed, credit unknown.\n")),
        }
    }
    if sharealike {
        out.push_str("\nShareAlike: if you distribute modified copies of CC BY-SA recordings themselves \
(for example an edited sample), share them under the same licence. Music made by playing them is your \
own work, but include the credit above.\n");
    }
    out
}

// ------------------------------------------------------------------ Studio integration

impl Studio {
    fn poll_factory(&mut self, ctx: &egui::Context) {
        // Per-frame History gesture lifecycle cleanup, independent of pad-load
        // polling optimizations.
        self.release_effect_pointer_ownership(ctx);
        // Escape is an audition-only shortcut here: it never touches project
        // playback, and a focused text field or modal keeps priority.
        if self.factory.previewer.is_active()
            && !ctx.wants_keyboard_input()
            && ctx.input(|input| input.key_pressed(egui::Key::Escape))
        {
            self.factory.previewer.stop();
            self.status = "preview stopped".into();
        }
        if self.factory.poll() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        let library_sample = self.factory.previewer.loading.as_ref().is_some_and(|(path, _)|
            self.library_selected.as_deref() == Some(format!("sample:{}", path.display()).as_str()));
        let resolved_fallback = self.poll_preview_fallback();
        let preview_busy = self.factory.previewer.poll();
        if let Some((Some(presentation), outcome)) = self.factory.previewer.take_completion() {
            self.status = match outcome {
                Ok(()) => presentation.playing_status,
                Err(error) => format!("{}: {error}", presentation.failure_prefix),
            };
        }
        if resolved_fallback || preview_busy || self.factory.previewer.is_resolving_raw() {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
        self.poll_pad_swap(ctx);
        self.poll_os_drop_route(ctx);
        if self.poll_import_tempo() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if library_sample && self.factory.previewer.loading.is_none() {
            self.status = if let Some(error) = &self.factory.previewer.error {
                format!("sample selected · preview unavailable: {error}")
            } else {
                "auditioning sample · drag it onto an audio track or pad to place it".into()
            };
        }
        let used = project_multisamplers(&self.project);
        for sfz in &used {
            self.multi_samples.request(sfz);
        }
        let (loaded, busy) = self.multi_samples.poll();
        if loaded {
            self.soundfont_rebuild_pending = true;
        }
        if busy {
            ctx.request_repaint_after(Duration::from_millis(60));
        }
        if !busy && self.multi_samples.slots.len() > used.len() {
            self.multi_samples.retain(&used);
        }
    }

    /// Load a factory multisample instrument on the selected MIDI track, or a
    /// new one.
    fn load_factory_instrument(&mut self, target: Option<u64>, pack: &str, sfz: &str, name: &str) {
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "finish the take before changing devices".into();
            return;
        }
        let track_id = match target.filter(|id| {
            self.project.tracks.iter().any(|t| t.id == *id && t.kind == TrackKind::Midi)
        }) {
            Some(id) => id,
            None => {
                self.add_midi_track();
                let Some(id) = self.selected_track else { return };
                id
            }
        };
        let state = MultiSamplerState {
            sfz: Some(SampleRef::Content { pack: pack.into(), path: sfz.into() }),
            name: name.to_string(),
            ..MultiSamplerState::default()
        };
        if !self.can_assign_flat_instrument(track_id) {
            return;
        }
        if let Some(track) = self.project.track_mut(track_id) {
            track.instrument = Some(BuiltinInstrument::multisampler(state));
            track.name = name.to_string();
            if let Some(insert) = track.live_clap_mut() {
                insert.enabled = false;
            }
        }
        self.selected_track = Some(track_id);
        self.detail = Detail::Channel;
        self.dirty = true;
        self.soundfont_rebuild_pending = true;
        self.status = format!("loading {name}…");
    }

    /// Load a factory kit into a DRUM RACK on the selected MIDI track or a new one.
    /// Returns false without touching the project when the loader refuses.
    fn load_factory_kit(&mut self, target: Option<u64>, pack: &str, kit: &daw_core::content::KitDef) -> bool {
        let target = target.filter(|id| {
            self.project.tracks.iter().any(|t| t.id == *id && t.kind == TrackKind::Midi)
        });
        if let Some(track_id) = target
            && !self.can_assign_flat_instrument(track_id)
        {
            return false;
        }
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "finish the take before changing devices".into();
            return false;
        }
        if target.is_none()
            && (self.project.tracks.len() >= MAX_TRACKS
                || self.visible_clip_count() >= self.visible_clip_limit())
        {
            self.error = Some(format!(
                "limit: at most {} clips and {MAX_TRACKS} tracks",
                self.visible_clip_limit()
            ));
            self.status = "limit reached; cannot add a track".into();
            return false;
        }
        let track_count_before = self.project.tracks.len();
        let selected_before = self.selected_track;
        self.load_native_device(target, DRUM_RACK_BANK);
        let Some(track_id) = self.selected_track else { return false };
        if target.is_none()
            && (self.project.tracks.len() != track_count_before + 1
                || self.selected_track == selected_before)
        {
            return false;
        }
        let loaded_drum_rack = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .is_some_and(|instrument| instrument.bank == DRUM_RACK_BANK);
        if !loaded_drum_rack {
            return false;
        }
        let rack = drum_rack_from_content_kit(pack, kit);
        if let Some(track) = self.project.track_mut(track_id) {
            if let Some(instrument) = track.instrument.as_mut() {
                instrument.drum_rack = Some(rack);
            }
            track.name = kit.name.clone();
        }
        self.soundfont_rebuild_pending = true;
        self.status = format!("{} loaded in a DRUM RACK", kit.name);
        true
    }

    /// Project tempo at the transport playhead; the cue preview follows the
    /// tempo in force where playback currently is, including after tempo
    /// changes and inside ramps. Display/preview only: never edits project.
    fn preview_project_bpm(&self) -> f64 {
        let map = &self.project.tempo_map;
        let tick = map
            .tick_at_frame(self.playhead_frame, self.sample_rate)
            .unwrap_or(0)
            .max(0);
        let at = MusicalTime::from_ticks(tick);
        map.bpm_at(at)
            .or_else(|_| map.tempo_at(at).map(|tempo| tempo.bpm()))
            .unwrap_or(120.0)
    }

    fn preview_tempo_request_for(&self, hint: PreviewSoundHint) -> Option<TempoMatchRequest> {
        preview_tempo_request(self.playing, self.preview_project_bpm(), hint)
    }

    /// Tempo request for replaying the item named in the cue player from the
    /// current transport position, instead of reusing the position at which
    /// it was first clicked.
    fn replay_preview_request(&self) -> Option<TempoMatchRequest> {
        let hint = self.factory.previewer.track()?.hint;
        self.preview_tempo_request_for(hint)
    }

    /// Start one presented audition, updating status immediately from the
    /// synchronous setup outcome; the decode worker's terminal outcome is
    /// consumed later by `poll_factory` through `take_completion`.
    #[allow(clippy::too_many_arguments)]
    fn start_presented_preview(
        &mut self,
        path: PathBuf,
        source_pack_root: Option<PathBuf>,
        id: &str,
        name: &str,
        tempo_match: Option<TempoMatchRequest>,
        hint: PreviewSoundHint,
        presentation: PreviewPresentation,
    ) {
        self.factory.previewer.set_volume(self.factory.volume);
        self.factory.previewer.play_track(
            path,
            source_pack_root,
            id.to_string(),
            name.to_string(),
            tempo_match,
            hint,
            Some(presentation.clone()),
        );
        if self.factory.previewer.is_loading() {
            self.factory.previewer.error = presentation.diagnostics.clone();
            self.status = presentation.loading_status.clone();
        } else {
            let existing = self
                .factory
                .previewer
                .error
                .take()
                .unwrap_or_else(|| "preview playback failed".into());
            let combined = combine_preview_error(existing, &Some(presentation.clone()), None);
            self.factory.previewer.error = Some(combined.clone());
            self.status = format!("{}: {combined}", presentation.failure_prefix);
        }
    }

    /// Play a generated preview immediately when it is ready. Kept separate
    /// from raw fallback resolution so accepted rows with a generated Ogg
    /// never synchronously read/parse SFZ mappings.
    fn play_generated_preview_if_ready(
        &mut self,
        id: &str,
        name: &str,
        hint: PreviewSoundHint,
    ) -> bool {
        let tempo_match = self.preview_tempo_request_for(hint);
        match self.factory.generated_preview_state(id) {
            GeneratedPreviewState::Ready(path) => {
                self.start_presented_preview(
                    path,
                    None,
                    id,
                    name,
                    tempo_match,
                    hint,
                    generated_preview_presentation(name),
                );
                true
            }
            _ => false,
        }
    }

    /// Apply a completed off-UI-thread raw fallback lookup.
    fn poll_preview_fallback(&mut self) -> bool {
        let Some((id, name, hint, result)) = self.factory.previewer.poll_raw_fallback() else {
            return false;
        };
        let generated = self.factory.generated_preview_state(&id);
        let manifest_error = self.factory.preview_error.clone();
        match result {
            RawFallbackResult::Audio(audio) => match generated {
                GeneratedPreviewState::Ready(generated_path) => {
                    let tempo_match = self.preview_tempo_request_for(hint);
                    self.start_presented_preview(
                        generated_path,
                        None,
                        &id,
                        &name,
                        tempo_match,
                        hint,
                        generated_preview_presentation(&name),
                    );
                }
                other => {
                    self.play_validated_raw_fallback(
                        &id,
                        &name,
                        &audio,
                        hint,
                        &other,
                        manifest_error.as_deref(),
                    );
                }
            },
            RawFallbackResult::MissingSource(path) => match generated {
                GeneratedPreviewState::Ready(generated_path) => {
                    let tempo_match = self.preview_tempo_request_for(hint);
                    self.start_presented_preview(
                        generated_path,
                        None,
                        &id,
                        &name,
                        tempo_match,
                        hint,
                        generated_preview_presentation(&name),
                    );
                }
                other => {
                    self.report_raw_fallback_failure(
                        &name,
                        &other,
                        manifest_error.as_deref(),
                        format!("source file is missing: {}", path.display()),
                        true,
                    );
                }
            }
            RawFallbackResult::Error(message) => {
                self.report_raw_fallback_failure(
                    &name,
                    &generated,
                    manifest_error.as_deref(),
                    message,
                    false,
                );
            }
        }
        true
    }

    fn play_validated_raw_fallback(
        &mut self,
        id: &str,
        name: &str,
        audio: &RawFallbackAudio,
        hint: PreviewSoundHint,
        generated: &GeneratedPreviewState,
        manifest_error: Option<&str>,
    ) {
        let tempo_match = self.preview_tempo_request_for(hint);
        let presentation = raw_fallback_presentation(name, generated, manifest_error);
        self.start_presented_preview(
            audio.path.clone(),
            Some(audio.pack_root.clone()),
            id,
            name,
            tempo_match,
            hint,
            presentation,
        );
    }

    fn report_raw_fallback_failure(
        &mut self,
        name: &str,
        generated: &GeneratedPreviewState,
        manifest_error: Option<&str>,
        raw_error: String,
        missing_source: bool,
    ) {
        self.factory.previewer.forget_item();
        let mut errors = generated_preview_failure_messages(generated);
        let mut status_parts = Vec::new();
        if let Some(error) = manifest_error {
            errors.push(format!("preview manifest is unreadable: {error}"));
            status_parts.push("preview manifest unreadable");
        }
        match generated {
            GeneratedPreviewState::MissingFile(_) => status_parts.push("preview file missing"),
            GeneratedPreviewState::Problem(_) => status_parts.push("generated preview unavailable"),
            _ => {}
        }
        errors.push(raw_error);
        if missing_source {
            status_parts.push("source file is missing");
        } else {
            status_parts.push("source mapping failed");
        }
        self.factory.previewer.error = Some(errors.join("; "));
        self.status = format!("{name}: {}", status_parts.join(", "));
    }

    /// Start the generated preview for a factory item, or fall back to a raw
    /// source sample when no preview is available. Instrument/kit callers pass
    /// their resolved raw source; one-shots/loops pass the file itself.
    /// Missing preview files (broken install paths), unreadable manifests,
    /// missing source assets and not-yet-generated previews get distinct
    /// messages. This never touches the project, history or audio graph.
    fn start_factory_preview_with(
        &mut self,
        id: &str,
        name: &str,
        fallback: Option<PathBuf>,
        hint: PreviewSoundHint,
    ) {
        let tempo_match = self.preview_tempo_request_for(hint);
        let manifest_error = self.factory.preview_error.clone();
        let mut generated_problem = None;
        let mut missing_generated = None;
        match self.factory.generated_preview_state(id) {
            GeneratedPreviewState::Ready(path) => {
                self.start_presented_preview(
                    path,
                    None,
                    id,
                    name,
                    tempo_match,
                    hint,
                    generated_preview_presentation(name),
                );
                return;
            }
            GeneratedPreviewState::MissingFile(path) => missing_generated = Some(path),
            GeneratedPreviewState::Problem(reason) => generated_problem = Some(reason),
            GeneratedPreviewState::Absent => {}
        }
        if let Some(path) = fallback {
            if path.is_file() {
                let generated_state = if let Some(path) = missing_generated.clone() {
                    GeneratedPreviewState::MissingFile(path)
                } else if let Some(reason) = generated_problem.clone() {
                    GeneratedPreviewState::Problem(reason)
                } else {
                    GeneratedPreviewState::Absent
                };
                let presentation =
                    raw_fallback_presentation(name, &generated_state, manifest_error.as_deref());
                self.start_presented_preview(
                    path,
                    None,
                    id,
                    name,
                    tempo_match,
                    hint,
                    presentation,
                );
            } else {
                self.factory.previewer.forget_item();
                let mut errors = Vec::new();
                if let Some(error) = &manifest_error {
                    errors.push(format!("preview manifest is unreadable: {error}"));
                }
                if let Some(path) = &missing_generated {
                    errors.push(format!(
                        "preview file is missing: {} (the manifest points to a file that is not installed; regenerate or reinstall previews)",
                        path.display()
                    ));
                }
                errors.push(format!("source file is missing: {}", path.display()));
                self.factory.previewer.error = Some(errors.join("; "));
                self.status = if manifest_error.is_some() {
                    format!("{name}: preview manifest unreadable and source file is missing")
                } else if missing_generated.is_some() {
                    format!("{name}: preview file and source file are missing")
                } else {
                    format!("{name}: source file is missing")
                };
            }
            return;
        }
        self.factory.previewer.forget_item();
        if let Some(path) = missing_generated {
            self.factory.previewer.error = Some(format!(
                "preview file is missing: {} (the manifest points to a file that is not installed; regenerate or reinstall previews)",
                path.display()
            ));
            self.status = format!("preview file missing for {name}");
        } else if let Some(problem) = generated_problem {
            self.factory.previewer.error = Some(problem);
            self.status = format!("preview unavailable for {name}");
        } else if let Some(error) = &manifest_error {
            self.factory.previewer.error = Some(format!("preview manifest is unreadable: {error}"));
            self.status = format!("preview manifest unreadable for {name}");
        } else {
            self.factory.previewer.error = Some(format!(
                "no preview generated for {name}. run: cargo run -p daw-engine --bin render-previews -- --set fixtures"
            ));
            self.status = format!("no preview for {name} yet");
        }
    }

    /// Preview a built-in PNO-1/EPN-1/SYN-1/FM-1 preset by index.
    fn start_native_preview(&mut self, kind: daw_engine::NativeKind, preset: usize) {
        let Some(preset) = kind.presets().get(preset) else { return };
        let id = native_preset_id(kind.bank(), preset.name);
        let name = format!("{} · {}", kind.code(), preset.name);
        self.start_factory_preview_with(
            &id,
            &name,
            None,
            PreviewSoundHint { loop_kind: Some(true), bpm: None },
        );
    }

    /// Space on a selected built-in preset (including while the project is
    /// playing) toggles its cue preview. The cue stream is independent of the
    /// transport, so playback never stops to audition a preset.
    fn toggle_native_preview(&mut self, kind: daw_engine::NativeKind, preset: usize) -> bool {
        let Some(preset_ref) = kind.presets().get(preset) else { return false };
        let id = native_preset_id(kind.bank(), preset_ref.name);
        if self.factory.previewer.is_active()
            && self.factory.previewer.track().is_some_and(|track| track.id == id)
        {
            self.factory.previewer.stop();
            self.status = "preview stopped".into();
        } else {
            self.start_native_preview(kind, preset);
        }
        true
    }

    /// The compact cue transport and waveform beneath the factory detail box
    /// and every other Library section while a preview is active.
    fn factory_preview_player(&mut self, ui: &mut egui::Ui) {
        let Some(track) = self.factory.previewer.track().cloned() else { return };
        let playing = self.factory.previewer.is_playing();
        let loading = self.factory.previewer.is_loading();
        let mut looping = self.factory.previewer.loop_enabled();
        let progress = self.factory.previewer.progress_fraction().unwrap_or(0.0);
        let matched = self.factory.previewer.tempo_match();
        egui::Frame::new()
            .fill(EG_CARBON)
            .stroke(Stroke::new(1.0_f32, EG_LINE2))
            .inner_margin(egui::Margin::same(7))
            .corner_radius(3.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let label = if playing {
                        "■ STOP"
                    } else if loading {
                        "… LOADING"
                    } else {
                        "▶ PLAY"
                    };
                    if eg_key(
                        ui,
                        ("factory-preview-play", &track.id),
                        Vec2::new(46.0, 22.0),
                        label,
                        playing,
                        EgKeyStyle::Primary,
                    )
                    .on_hover_text("play or stop the preview through the dedicated cue output. escape also stops it.")
                    .clicked()
                    {
                        if playing || loading {
                            self.factory.previewer.stop();
                        } else {
                            let tempo_match = self.replay_preview_request();
                            if let Some(status) = track
                                .presentation
                                .as_ref()
                                .map(|presentation| presentation.loading_status.clone())
                            {
                                self.status = status;
                            }
                            self.factory.previewer.replay(tempo_match);
                        }
                        ui.ctx().request_repaint();
                    }
                    if eg_key(
                        ui,
                        ("factory-preview-loop", &track.id),
                        Vec2::new(42.0, 22.0),
                        "LOOP",
                        looping,
                        EgKeyStyle::Toggle,
                    )
                    .on_hover_text("repeat the preview until stop or another sound is selected.")
                    .clicked()
                    {
                        looping = !looping;
                        self.factory.previewer.set_loop(looping);
                        ui.ctx().request_repaint();
                    }
                    if let Some(matched) = matched {
                        ui.label(egui::RichText::new(format!("{:.0} bpm", matched.target_bpm)).size(11.0).color(EG_BONE))
                            .on_hover_text(format!(
                                "preview matched to the playing project tempo: {:.1} → {:.1} bpm, speed {:.2}×. previewing changes nothing in the project.",
                                matched.source_bpm, matched.target_bpm, matched.speed));
                    } else if let Some(Some(tempo)) = self.factory.previewer.tempo() {
                        ui.label(egui::RichText::new(format!("{:.1} bpm", tempo.bpm)).size(11.0).color(EG_BONE))
                            .on_hover_text(format!(
                                "tempo measured from this sound, {:.0}% sure. start playback and preview to match it. previewing changes nothing in the project.",
                                tempo.confidence * 100.0));
                    }
                    let name_color = if self.factory.previewer.error.is_some() { EG_REC } else { EG_BONE };
                    let name = ui.add(
                        egui::Label::new(egui::RichText::new(&track.name).size(11.0).color(name_color))
                            .truncate(),
                    );
                    match &self.factory.previewer.error {
                        Some(error) => name.on_hover_text(error),
                        None => name.on_hover_text(&track.id),
                    };
                    let mut volume = self.factory.volume;
                    if eg_fader(ui, &mut volume, 1.0, 0.7, Vec2::new(58.0, 15.0), false, EG_COBALT)
                        .help(
                            "CUE LEVEL",
                            "level of the dedicated cue signal. it does not pass through any track, the master or rendered stems. wheel nudges it; double-click returns to 70%.",
                        )
                        .changed()
                    {
                        self.factory.volume = volume;
                        self.factory.previewer.set_volume(volume);
                    }
                });
                // Real waveform of the decoded (and tempo-matched) preview.
                // Peaks come from the decode worker, never from a fake curve.
                let (wave, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), 20.0),
                    Sense::hover(),
                );
                let painter = ui.painter_at(wave);
                painter.rect_filled(wave, 1.0, EG_VOID);
                painter.line_segment(
                    [wave.left_center(), wave.right_center()],
                    Stroke::new(1.0_f32, EG_LINE),
                );
                if let Some((_, peaks, _)) = &self.factory.previewer.peaks
                    && !peaks.is_empty()
                {
                    let n = peaks.len();
                    for (i, peak) in peaks.iter().enumerate() {
                        let x = wave.left() + (i as f32 + 0.5) * wave.width() / n as f32;
                        let h = (peak.clamp(0.0, 1.0) * wave.height() * 0.46).max(0.5);
                        painter.line_segment(
                            [Pos2::new(x, wave.center().y - h), Pos2::new(x, wave.center().y + h)],
                            Stroke::new(1.0_f32, EG_EMBER.gamma_multiply(0.8)),
                        );
                    }
                    let x = wave.left() + progress.clamp(0.0, 1.0) * wave.width();
                    painter.line_segment(
                        [Pos2::new(x, wave.top()), Pos2::new(x, wave.bottom())],
                        Stroke::new(1.0_f32, EG_BONE),
                    );
                }
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), 3.0),
                    Sense::hover(),
                );
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 1.0, EG_VOID);
                if progress > 0.0 && (playing || loading) {
                    let filled = Rect::from_min_size(
                        rect.min,
                        Vec2::new(rect.width() * progress, rect.height()),
                    );
                    painter.rect_filled(filled, 1.0, EG_EMBER);
                }
            });
    }

    /// The FACTORY section of the Library.
    fn factory_browser(&mut self, ui: &mut egui::Ui, query: &str) {
        let Some(library) = self.factory.library.clone() else {
            eg_empty_state(ui, EgGlyph::Crate, "reading the factory library…", None);
            return;
        };
        if library.packs.is_empty() {
            eg_group_row(ui, "factory", Some(0));
            eg_empty_state(ui, EgGlyph::Crate, "the crate is empty. install the factory packs to fill it.", None);
            ui.label(egui::RichText::new(format!(
                "tools/content/rusty_content.py build --tier core  →  {}",
                library.root.display())).font(eg_mono(9.5)).color(EG_ASH));
            return;
        }
        // ---- filter keys
        let key = |ui: &mut egui::Ui, label: &str, on: bool, hint: &str| {
            eg_key(ui, ("factory-filter", label), Vec2::new(0.0_f32.max(label.len() as f32 * 7.0 + 14.0), 20.0),
                label, on, EgKeyStyle::Toggle).on_hover_text(hint).clicked()
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
            for (kind, label, hint) in [
                (FactoryKind::Real, "REAL", "recorded acoustic and electric instruments that passed the catalogue audit."),
                (FactoryKind::All, "ALL", "everything in the factory library."),
                (FactoryKind::Instruments, "INSTR", "playable multisampled instruments (MULTI-SAMPLER)."),
                (FactoryKind::Kits, "KITS", "ready-made DRUM RACK kits."),
                (FactoryKind::OneShots, "SHOTS", "one-shot samples."),
                (FactoryKind::Loops, "LOOPS", "loops and ambience beds."),
                (FactoryKind::Favourites, "★", "your favourite sounds."),
                (FactoryKind::Recent, "RECENT", "sounds you used recently."),
            ] {
                if key(ui, label, self.factory.kind == kind, hint) {
                    if (kind == FactoryKind::Real) != (self.factory.kind == FactoryKind::Real) {
                        self.factory.family = None; // the two family vocabularies differ
                    }
                    self.factory.kind = kind;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
            for (licence, label, hint) in [
                (FactoryLicence::Any, "ANY LICENCE", "show every licence."),
                (FactoryLicence::Cc0, "CC0", "public domain: no conditions."),
                (FactoryLicence::By, "CC BY", "free to use; credit the author when you share your work."),
                (FactoryLicence::BySa, "CC BY-SA", "credit the author; modified copies of the recordings must stay cc by-sa."),
            ] {
                if key(ui, label, self.factory.licence == licence, hint) {
                    self.factory.licence = licence;
                }
            }
        });
        ui.horizontal(|ui| {
            let packs = library.packs.iter().map(|p| (p.manifest.id.clone(), p.manifest.name.clone()));
            let current = self.factory.pack.as_ref().and_then(|id| library.pack(id)).map_or("all packs".to_string(), |p| p.manifest.name.clone());
            egui::ComboBox::from_id_salt("factory_pack")
                .selected_text(current)
                .width(ui.available_width() * 0.55)
                .show_ui(ui, |ui| { eg_menu_body(ui);
                    ui.selectable_value(&mut self.factory.pack, None, "all packs");
                    for (id, name) in packs {
                        ui.selectable_value(&mut self.factory.pack, Some(id), name);
                    }
                });
            let mut families: BTreeSet<String> = BTreeSet::new();
            if self.factory.kind == FactoryKind::Real {
                families.extend(RecordedCatalogue::embedded().families_present().into_iter().map(String::from));
            } else {
                for pack in &library.packs {
                    families.extend(pack.manifest.instruments.iter().map(|i| i.family.clone()));
                    families.extend(pack.assets.iter().filter(|a| a.kind != "zone").map(|a| a.family.clone()));
                }
            }
            egui::ComboBox::from_id_salt("factory_family")
                .selected_text(self.factory.family.as_deref().map_or("all families".to_string(), family_label))
                .width(ui.available_width())
                .show_ui(ui, |ui| { eg_menu_body(ui);
                    ui.selectable_value(&mut self.factory.family, None, "all families");
                    for family in families.into_iter().filter(|f| !f.is_empty()) {
                        let label = family_label(&family);
                        ui.selectable_value(&mut self.factory.family, Some(family), label);
                    }
                });
        });
        ui.add_space(4.0);
        self.factory.refresh_rows(query);
        let rows = self.factory.rows.clone();
        eg_group_row(ui, &format!("factory · {} packs", library.packs.len()), Some(rows.len()));

        // Reserve room for the detail, credits and preview transport.
        let list_height = (ui.available_height() - 258.0).max(120.0);
        let mut selected_row: Option<FactoryRow> = None;
        egui::ScrollArea::vertical()
            .id_salt("factory_rows")
            .max_height(list_height)
            .auto_shrink([false, false])
            .show_rows(ui, 28.0, rows.len(), |ui, range| {
                ui.set_max_width(ui.available_width());
                for row in &rows[range] {
                    let pack = row_pack(&library, *row);
                    let lic = pack.manifest.license.short();
                    let selected = self.factory.selected == Some(*row);
                    let response = match *row {
                        FactoryRow::Instrument(_, i) => {
                            let inst = &pack.manifest.instruments[i as usize];
                            let r = eg_list_row(ui, EgGlyph::Keys, &format!("{}  {}", inst.name, pack.manifest.name.to_lowercase()), "DRAG", selected, true)
                                .help("INSTRUMENT", format!("{} ({}, {}). click to audition; drag onto a midi track to play it in a MULTI-SAMPLER.",
                                    inst.name, pack.manifest.name, lic));
                            r.dnd_set_drag_payload(LibraryItem::FactoryInstrument(pack.manifest.id.clone(), inst.sfz.clone(), format!("{} {}", pack.manifest.name, inst.name)));
                            r
                        }
                        FactoryRow::Kit(_, k) => {
                            let kit = &pack.manifest.kits[k as usize];
                            let r = eg_list_row(ui, EgGlyph::Grid, &kit.name, "KIT", selected, true)
                                .help("DRUM KIT", format!("{} pads from {} ({}). click to audition; drag onto a midi track to load it in a DRUM RACK.",
                                    kit.pads.len(), pack.manifest.name, lic));
                            r.dnd_set_drag_payload(LibraryItem::FactoryKit(pack.manifest.id.clone(), k as usize));
                            r
                        }
                        FactoryRow::Sound(_, a) => {
                            let asset = &pack.assets[a as usize];
                            let star = if self.factory.favourites.contains(&asset.id) { "★ " } else { "" };
                            let tag = match (asset.bpm, asset.kind.as_str()) {
                                (Some(bpm), _) => format!("{bpm:.0} bpm"),
                                (None, "loop") => "LOOP".into(),
                                _ => lic.clone(),
                            };
                            let playing = self.factory.previewer.track().is_some_and(|track| track.id == asset.id);
                            let r = eg_row(ui, EgRow {
                                glyph: EgGlyph::Wave,
                                name: &format!("{star}{}", asset.name),
                                tag: &tag,
                                selected,
                                enabled: true,
                                nested: false,
                                progress: playing.then(|| self.factory.previewer.progress_fraction()).flatten(),
                            })
                                .help("SAMPLE", format!("{} · {} · {}. click to audition. drag onto an audio track, a drum pad or the sampler.",
                                    asset.name, pack.manifest.name, lic));
                            if let Some(path) = pack.file(&asset.path) {
                                r.dnd_set_drag_payload(LibraryItem::FactorySample(pack.manifest.id.clone(), asset.path.clone(), path));
                            }
                            r
                        }
                    };
                    if selected && self.library.scroll_to_selected {
                        response.scroll_to_me(Some(egui::Align::Center));
                    }
                    if response.clicked() {
                        selected_row = Some(*row);
                    }
                }
            });
        if let Some(row) = selected_row {
            self.factory.selected = Some(row);
            // A click inside the Library focuses its keyboard context so the
            // arrows and Enter move rows instead of nudging arrangement clips.
            self.library.focus_requested = true;
            let item = self.factory_row_item(row);
            let swapped = item.is_some_and(|item| {
                self.library.hot_swap.is_some() && self.apply_hot_swap_item(&item)
            });
            if !swapped && self.library.auto_preview {
                self.preview_factory_row(row);
            }
        }
        ui.add_space(6.0);
        self.factory_info(ui, &library);
    }

    /// The LibraryItem payload a factory row would drag or load.
    fn factory_row_item(&self, row: FactoryRow) -> Option<LibraryItem> {
        let library = self.factory.library.as_ref()?;
        let pack = row_pack(library, row);
        match row {
            FactoryRow::Instrument(_, i) => {
                let inst = pack.manifest.instruments.get(i as usize)?;
                Some(LibraryItem::FactoryInstrument(
                    pack.manifest.id.clone(),
                    inst.sfz.clone(),
                    format!("{} {}", pack.manifest.name, inst.name),
                ))
            }
            FactoryRow::Kit(_, k) => Some(LibraryItem::FactoryKit(pack.manifest.id.clone(), k as usize)),
            FactoryRow::Sound(_, a) => {
                let asset = pack.assets.get(a as usize)?;
                Some(LibraryItem::FactorySample(
                    pack.manifest.id.clone(),
                    asset.path.clone(),
                    pack.file(&asset.path).unwrap_or_default(),
                ))
            }
        }
    }

    fn factory_row_label(&self, row: FactoryRow) -> String {
        let Some(library) = self.factory.library.as_ref() else { return String::new() };
        let pack = row_pack(library, row);
        match row {
            FactoryRow::Instrument(_, i) => pack
                .manifest
                .instruments
                .get(i as usize)
                .map(|inst| format!("{} {}", pack.manifest.name, inst.name))
                .unwrap_or_default(),
            FactoryRow::Kit(_, k) => pack
                .manifest
                .kits
                .get(k as usize)
                .map(|kit| kit.name.clone())
                .unwrap_or_default(),
            FactoryRow::Sound(_, a) => pack
                .assets
                .get(a as usize)
                .map(|asset| asset.name.clone())
                .unwrap_or_default(),
        }
    }

    /// Play one factory row's generated/fallback preview through the cue.
    fn preview_factory_row(&mut self, row: FactoryRow) {
        let library = match self.factory.library.clone() {
            Some(library) => library,
            None => return,
        };
        let pack_index = match row {
            FactoryRow::Instrument(p, _) | FactoryRow::Kit(p, _) | FactoryRow::Sound(p, _) => {
                p as usize
            }
        };
        match row {
            FactoryRow::Sound(_, a) => {
                let prepared = library.packs.get(pack_index).and_then(|pack| {
                    let asset = pack.assets.get(a as usize)?;
                    Some((
                        asset.id.clone(),
                        asset.name.clone(),
                        pack.file(&asset.path),
                        PreviewSoundHint {
                            loop_kind: Some(asset.kind == "loop"),
                            bpm: asset.bpm.map(f64::from),
                        },
                    ))
                });
                let Some((id, name, fallback, hint)) = prepared else {
                    return;
                };
                self.start_factory_preview_with(&id, &name, fallback, hint);
            }
            FactoryRow::Instrument(_, i) => {
                let prepared = library.packs.get(pack_index).and_then(|pack| {
                    let inst = pack.manifest.instruments.get(i as usize)?;
                    let name = format!("{} {}", pack.manifest.name, inst.name);
                    let id = instrument_id(&pack.manifest.id, &inst.sfz);
                    let gate = instrument_preview_gate(&pack.manifest.id, &inst.sfz);
                    Some((name, id, gate))
                });
                let Some((name, id, gate)) = prepared else {
                    return;
                };
                if let Err(reason) = gate {
                    self.factory.previewer.forget_item();
                    self.factory.previewer.error =
                        Some(format!("{name} is not an accepted recorded patch: {reason}"));
                    self.status = format!("no preview for {name}: {reason}");
                    return;
                }
                let hint = PreviewSoundHint {
                    loop_kind: Some(true),
                    bpm: None,
                };
                if self.play_generated_preview_if_ready(&id, name.trim(), hint) {
                    return;
                }
                self.factory.previewer.forget_item();
                self.factory.previewer.start_raw_fallback(
                    library,
                    RawFallbackTarget::Instrument {
                        pack: pack_index,
                        index: i as usize,
                    },
                    id,
                    name.trim().to_string(),
                    hint,
                );
                self.status = format!("resolving raw source for {}", name.trim());
            }
            FactoryRow::Kit(_, k) => {
                let prepared = library.packs.get(pack_index).and_then(|pack| {
                    let kit = pack.manifest.kits.get(k as usize)?;
                    let name = format!("{} · {}", pack.manifest.name, kit.name);
                    let id = kit_id(&pack.manifest.id, &kit.name);
                    Some((name, id))
                });
                let Some((name, id)) = prepared else {
                    return;
                };
                let hint = PreviewSoundHint {
                    loop_kind: Some(true),
                    bpm: None,
                };
                if self.play_generated_preview_if_ready(&id, &name, hint) {
                    return;
                }
                self.factory.previewer.forget_item();
                self.factory.previewer.start_raw_fallback(
                    library,
                    RawFallbackTarget::Kit {
                        pack: pack_index,
                        index: k as usize,
                    },
                    id,
                    name.clone(),
                    hint,
                );
                self.status = format!("resolving raw source for {name}");
            }
        }
    }

    /// Space in a focused Factory section toggles the selected row's preview.
    fn toggle_factory_row_preview(&mut self, row: FactoryRow) -> bool {
        let library = match self.factory.library.as_ref() {
            Some(library) => library,
            None => return false,
        };
        let pack = row_pack(library, row);
        let id = match row {
            FactoryRow::Sound(_, a) => pack.assets.get(a as usize).map(|asset| asset.id.clone()),
            FactoryRow::Instrument(_, i) => pack
                .manifest
                .instruments
                .get(i as usize)
                .map(|inst| instrument_id(&pack.manifest.id, &inst.sfz)),
            FactoryRow::Kit(_, k) => pack
                .manifest
                .kits
                .get(k as usize)
                .map(|kit| kit_id(&pack.manifest.id, &kit.name)),
        };
        let Some(id) = id else { return false };
        if (self.factory.previewer.is_active()
            && self.factory.previewer.track().is_some_and(|track| track.id == id))
            || self.factory.previewer.is_resolving_raw_id(&id)
        {
            self.factory.previewer.stop();
            self.status = "preview stopped".into();
        } else {
            self.preview_factory_row(row);
        }
        true
    }

    /// Enter in a focused Factory section loads the selected row to the
    /// chosen target (hot-swap pad/instrument, selected drum pad or track).
    fn activate_factory_row(&mut self, row: FactoryRow) {
        if let Some(item) = self.factory_row_item(row) {
            self.activate_library_item(item);
        }
    }

    /// Arrow/Enter/Space handling while the Factory section owns keyboard
    /// focus. Keys were consumed before the global shortcut pass.
    fn factory_keyboard(&mut self, ctx: &egui::Context, down: bool, up: bool, enter: bool, space: bool) {
        let rows = self.factory.rows.clone();
        if rows.is_empty() {
            if space {
                if self.playing { self.stop_playback(); } else { self.start_playback(); }
            }
            return;
        }
        let current = self
            .factory
            .selected
            .and_then(|selected| rows.iter().position(|row| *row == selected));
        if down || up {
            let index = match (current, down) {
                (Some(index), true) => (index + 1).min(rows.len() - 1),
                (Some(index), false) => index.saturating_sub(1),
                (None, true) => 0,
                (None, false) => rows.len() - 1,
            };
            let row = rows[index];
            self.factory.selected = Some(row);
            self.library.scroll_to_selected = true;
            let label = self.factory_row_label(row);
            self.status = format!("{label} · enter loads · space previews");
            ctx.request_repaint();
            return;
        }
        if enter {
            if let Some(row) = self.factory.selected.filter(|row| rows.contains(row)) {
                self.activate_factory_row(row);
            }
            return;
        }
        if space {
            if let Some(row) = self.factory.selected.filter(|row| rows.contains(row)) {
                if !self.toggle_factory_row_preview(row) {
                    if self.playing { self.stop_playback(); } else { self.start_playback(); }
                }
            } else if self.playing {
                self.stop_playback();
            } else {
                self.start_playback();
            }
        }
    }

    /// Details, audition and licence of the selected factory row.
    fn factory_info(&mut self, ui: &mut egui::Ui, library: &ContentLibrary) {
        let Some(row) = self.factory.selected else {
            ui.horizontal(|ui| {
                if ui.small_button("credits & licences").clicked() {
                    self.factory.show_credits = true;
                }
                ui.label(egui::RichText::new(format!("{} sounds · index {:.0} ms",
                    library.asset_count(), self.factory.index_ms)).size(10.0).color(STUDIO_DIM));
            });
            return;
        };
        if !matches!(row, FactoryRow::Instrument(p, _) | FactoryRow::Kit(p, _) | FactoryRow::Sound(p, _) if (p as usize) < library.packs.len()) {
            self.factory.selected = None;
            return;
        }
        let pack = row_pack(library, row);
        let m = &pack.manifest;
        let frame = egui::Frame::new().fill(EG_CARBON).stroke(Stroke::new(1.0_f32, EG_LINE2))
            .inner_margin(egui::Margin::same(8)).corner_radius(3.0);
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            let title = match row {
                FactoryRow::Instrument(_, i) => m.instruments[i as usize].name.clone(),
                FactoryRow::Kit(_, k) => m.kits[k as usize].name.clone(),
                FactoryRow::Sound(_, a) => pack.assets[a as usize].name.clone(),
            };
            ui.label(egui::RichText::new(title).size(12.0).color(EG_BONE));
            ui.label(egui::RichText::new(format!("{} · {}", m.name, m.publisher)).size(10.0).color(STUDIO_DIM));
            if let FactoryRow::Sound(_, a) = row {
                let asset: &AssetRecord = &pack.assets[a as usize];
                // On a 1280x800 window the sample facts and waveform would push
                // the player below the panel. Keep the credits and player;
                // the waveform returns on a taller window.
                let compact_detail = ui.available_height() < 170.0;
                // Waveform of the auditioned file.
                let (rect, response) = if compact_detail {
                    (Rect::NOTHING, None)
                } else {
                    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 38.0), Sense::click());
                    (rect, Some(response))
                };
                let painter = ui.painter_at(rect);
                if !compact_detail {
                    painter.rect_filled(rect, 2.0, EG_VOID);
                }
                let path = pack.file(&asset.path);
                let showing_current = self.factory.previewer.track()
                    .is_some_and(|track| track.id == asset.id);
                if let Some((_, peaks, _)) = &self.factory.previewer.peaks
                    && showing_current
                {
                    let n = peaks.len().max(1);
                    for (i, peak) in peaks.iter().enumerate() {
                        let x = rect.left() + (i as f32 + 0.5) * rect.width() / n as f32;
                        let h = (peak.min(1.0) * rect.height() * 0.48).max(0.5);
                        painter.line_segment([Pos2::new(x, rect.center().y - h), Pos2::new(x, rect.center().y + h)],
                            Stroke::new(1.0_f32, EG_EMBER.gamma_multiply(0.8)));
                    }
                    if let Some(progress) = self.factory.previewer.progress() {
                        let x = rect.left() + progress.clamp(0.0, 1.0) * rect.width();
                        painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0_f32, EG_BONE));
                    }
                } else if !compact_detail {
                    painter.text(rect.center(), egui::Align2::CENTER_CENTER, "CLICK TO AUDITION", eg_mono(9.0), EG_SMOKE);
                }
                if response.is_some_and(|response| response.clicked()) {
                    self.library.focus_requested = true;
                    self.start_factory_preview_with(
                        &asset.id,
                        &asset.name,
                        path.clone(),
                        PreviewSoundHint {
                            loop_kind: Some(asset.kind == "loop"),
                            bpm: asset.bpm.map(f64::from),
                        },
                    );
                }
                let mut facts = Vec::new();
                if let Some(rate) = asset.sample_rate { facts.push(format!("{:.1} kHz", rate as f32 / 1000.0)); }
                if let Some(bits) = asset.bit_depth { facts.push(format!("{bits}-bit")); }
                if let Some(ch) = asset.channels { facts.push(if ch == 1 { "mono".into() } else { "stereo".into() }); }
                if let Some(d) = asset.duration_s { facts.push(format!("{d:.2} s")); }
                if let Some(bpm) = asset.bpm { facts.push(format!("{bpm:.0} BPM ({})", asset.bpm_source.as_deref().unwrap_or("source"))); }
                if let Some(key) = &asset.key { facts.push(key.clone()); }
                if !compact_detail {
                    ui.label(egui::RichText::new(facts.join(" · ")).font(eg_mono(9.0)).color(EG_ASH));
                    ui.label(egui::RichText::new(if asset.modified {
                        format!("modified upstream: {}", asset.processing.as_deref().unwrap_or("see pack"))
                    } else {
                        "unmodified copy of the upstream file.".into()
                    }).size(9.5).color(STUDIO_DIM));
                }
                ui.horizontal(|ui| {
                    let fav = self.factory.favourites.contains(&asset.id);
                    if ui.small_button(if fav { "★ Favourite" } else { "☆ Favourite" }).clicked() {
                        if fav { self.factory.favourites.remove(&asset.id); } else { self.factory.favourites.insert(asset.id.clone()); }
                        self.factory.save_prefs();
                    }
                    let role = self.factory.preview_item(&asset.id)
                        .map_or("no preview", |item| item.role.label());
                    ui.label(egui::RichText::new(format!("PREVIEW · {role}")).font(eg_mono(8.5)).color(STUDIO_DIM));
                });
                if let Some(error) = &self.factory.previewer.error {
                    ui.label(egui::RichText::new(error).size(9.5).color(EG_REC));
                }
            }
            if let FactoryRow::Instrument(_, i) = row {
                let inst = &m.instruments[i as usize];
                let name = format!("{} {}", m.name, inst.name);
                match RecordedCatalogue::embedded().get(&m.id, &inst.sfz) {
                    Some(patch) => {
                        ui.label(egui::RichText::new(format!("{} · {} · {:.0} MB · up to {} voices",
                            family_label(&patch.family), patch.recording_kind.replace('_', " "),
                            patch.decoded_bytes as f64 / 1e6, patch.max_voices.max(1)))
                            .font(eg_mono(9.0)).color(EG_ASH));
                        if !patch.accepted {
                            ui.label(egui::RichText::new(format!("not in REAL: {}", patch.reasons.join("; ")))
                                .size(9.5).color(EG_REC));
                        }
                    }
                    None => {
                        ui.label(egui::RichText::new("not in the recorded catalogue: shown under ALL only.")
                            .size(9.5).color(STUDIO_DIM));
                    }
                }
                let (used, limit) = self.multi_samples.budget_use();
                ui.label(egui::RichText::new(format!("INSTRUMENT MEMORY {:.0} / {:.0} MB",
                    used as f64 / 1e6, limit as f64 / 1e6)).font(eg_mono(9.0)).color(EG_ASH));
                if eg_key(ui, ("factory-load", row_index_key(row)), Vec2::new(150.0, 22.0), "LOAD ON TRACK",
                    false, EgKeyStyle::Toggle)
                    .on_hover_text("put this instrument on the selected midi track, or on a new one. undo restores the previous sound.")
                    .clicked()
                {
                    let target = self.selected_track;
                    self.load_factory_instrument(target, &m.id, &inst.sfz, name.trim());
                }
            }
            let lic = &m.license;
            let licence_line = if lic.id == "CC0-1.0" {
                "cc0: public domain. no conditions; credit is welcome.".to_string()
            } else if lic.sharealike {
                format!("{}: credit required. modified copies of the recordings must stay {}.", lic.short(), lic.short())
            } else {
                format!("{}: free to use; credit the author when you share your work.", lic.short())
            };
            ui.label(egui::RichText::new(licence_line).size(10.0).color(if lic.sharealike { EG_EMBER } else { EG_ASH }));
            ui.horizontal(|ui| {
                if ui.small_button("credits & licences").clicked() {
                    self.factory.show_credits = true;
                }
                if !m.homepage.is_empty() {
                    ui.hyperlink_to("source", &m.homepage);
                }
            });
        });
    }

    /// The Credits & Licences window.
    fn factory_credits_window(&mut self, ctx: &egui::Context) {
        if !self.factory.show_credits {
            return;
        }
        let mut open = true;
        let library = self.factory.library.clone();
        eg_window("credits & licences")
            .open(&mut open)
            .default_size(Vec2::new(620.0, 520.0))
            .vscroll(true)
            .show(ctx, |ui| {
                ui.label(egui::RichText::new("Rusty's code is GPL-3.0-or-later. The factory sounds below are separate works by \
the people named, each under its own licence. Rusty does not put any licence on the music you make.").size(11.0));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("credits for this project").on_hover_text("list the factory sounds this project uses and the credit each needs.").clicked()
                        && let Some(library) = &library
                    {
                        self.factory.credits_text = Some(project_credits(&self.project, library));
                    }
                    if let Some(text) = &self.factory.credits_text
                        && ui.button("copy").clicked()
                    {
                        ui.ctx().copy_text(text.clone());
                    }
                });
                if let Some(text) = self.factory.credits_text.as_mut() {
                    ui.add(egui::TextEdit::multiline(text).text_color(EG_BONE).desired_rows(6).desired_width(f32::INFINITY).font(eg_mono(10.0)));
                }
                ui.separator();
                let Some(library) = &library else {
                    ui.label("the factory library is still loading.");
                    return;
                };
                if library.packs.is_empty() {
                    ui.label(format!("no packs installed in {}.", library.root.display()));
                }
                for pack in &library.packs {
                    let m = &pack.manifest;
                    ui.label(egui::RichText::new(&m.name).size(13.0).color(EG_BONE));
                    ui.label(egui::RichText::new(format!("{} · {} · {} sounds · {}", m.publisher, m.license.short(),
                        m.asset_count, format_bytes(m.installed_bytes))).size(10.0).color(STUDIO_DIM));
                    ui.label(egui::RichText::new(&m.attribution).size(10.5));
                    let obligations = if m.license.id == "CC0-1.0" {
                        "no conditions. credit is voluntary."
                    } else if m.license.sharealike {
                        "credit required. if you share modified copies of these recordings, use the same licence."
                    } else {
                        "credit required when you share work that uses these sounds."
                    };
                    ui.label(egui::RichText::new(obligations).size(10.0).color(EG_ASH));
                    ui.horizontal(|ui| {
                        if !m.license.url.is_empty() {
                            ui.hyperlink_to("licence", &m.license.url);
                        }
                        if !m.homepage.is_empty() {
                            ui.hyperlink_to("source", &m.homepage);
                        }
                        ui.label(egui::RichText::new(pack.dir.display().to_string()).font(eg_mono(8.5)).color(STUDIO_DIM));
                    });
                    ui.add_space(8.0);
                }
                for (dir, error) in &library.errors {
                    ui.colored_label(EG_REC, format!("could not read {}: {error}", dir.display()));
                }
            });
        if !open {
            self.factory.show_credits = false;
        }
    }

    fn draw_multisampler_device(&mut self, ui: &mut egui::Ui, track_id: u64) {
        let Some(state) = self.project.tracks.iter().find(|t| t.id == track_id)
            .and_then(|t| t.instrument.as_ref()).and_then(|i| i.multisampler.clone()) else { return };
        let mut edited = state.clone();
        let status = state.sfz.as_ref().map(|sfz| self.multi_samples.status(sfz));
        let handle = self.instrument_key(track_id).and_then(|key| self.multi_handles.get(&key));
        let voices = handle
            .map_or(0, |h| h.active_voices.load(Ordering::Relaxed));
        if voices > 0 || matches!(status, Some(MultiStatus::Loading(..))) {
            ui.ctx().request_repaint_after(Duration::from_millis(60));
        }
        let mut changed = false;
        chassis_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                let subtitle = match &status {
                    Some(MultiStatus::Ready(set)) => format!("{} ZONES · {:.0} MB · {} VOICES", set.zones.len(),
                        set.memory_bytes as f64 / 1e6, voices),
                    Some(MultiStatus::Loading(done, total)) => format!("LOADING {done}/{total}"),
                    Some(MultiStatus::Failed(_)) => "NOT LOADED".into(),
                    None => "NO INSTRUMENT".into(),
                };
                chassis_title(ui, "MULTI-SAMPLER", &format!("{} · {subtitle}", state.name.to_uppercase()), voices > 0);
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                changed |= chassis_knob(ui, "ms-gain", "GAIN", &mut edited.gain, 0.0..=2.0, 1.0,
                    |v| format!("{:+.1} dB", 20.0 * v.max(1e-4).log10()), "output level.");
                changed |= chassis_knob(ui, "ms-tune", "TUNE", &mut edited.tune_st, -24.0..=24.0, 0.0,
                    |v| format!("{v:+.0} ST"), "transpose the whole instrument in semitones.");
                changed |= chassis_knob(ui, "ms-rel", "RELEASE", &mut edited.release_scale, 0.1..=4.0, 1.0,
                    |v| format!("×{v:.2}"), "scale every zone's release time.");
                changed |= chassis_knob(ui, "ms-vel", "VELOCITY", &mut edited.velocity_sens, 0.0..=1.0, 1.0,
                    |v| format!("{:.0}%", v * 100.0), "how much key velocity changes the level (the instrument's own layers still switch by velocity).");
            });
            match &status {
                Some(MultiStatus::Ready(set)) => {
                    if !set.missing.is_empty() {
                        ui.colored_label(EG_REC, format!("{} samples could not be read; their zones are silent.", set.missing.len()));
                    }
                    if set.unsupported.is_empty() {
                        ui.label(egui::RichText::new("every sfz feature this instrument uses is supported.").size(10.0).color(EG_CHASSIS_INK));
                    } else {
                        let list = set.unsupported.keys().take(12).cloned().collect::<Vec<_>>().join(", ");
                        ui.label(egui::RichText::new(format!("ignored sfz features: {list}")).size(10.0).color(CHASSIS_DIM))
                            .on_hover_text("rusty plays the zones, velocity layers, round robins, release samples, pedal, loops and choke groups. these extra opcodes are not played yet.");
                    }
                    for note in &set.approximations {
                        ui.label(egui::RichText::new(note).size(10.0).color(CHASSIS_DIM));
                    }
                }
                Some(MultiStatus::Failed(error)) => {
                    ui.colored_label(EG_REC, format!("could not load: {error}"));
                    let missing = match (&state.sfz, &self.factory.library) {
                        (Some(SampleRef::Content { pack, path }), Some(library)) if library.pack(pack).is_none() => {
                            Some(missing_pack_notice(pack, path))
                        }
                        _ => None,
                    };
                    let advice = missing.unwrap_or_else(|| "install or repair the pack with tools/content/rusty_content.py, then reopen the project.".into());
                    ui.label(egui::RichText::new(advice).size(10.0).color(CHASSIS_DIM));
                }
                _ => {}
            }
            if let Some(SampleRef::Content { pack, .. }) = &state.sfz
                && let Some(library) = &self.factory.library
                && let Some(installed) = library.pack(pack)
            {
                ui.label(egui::RichText::new(format!("{} · {}", installed.manifest.attribution, installed.manifest.license.short()))
                    .size(9.5).color(CHASSIS_DIM));
            }
        });
        if changed {
            if let Some(handle) = handle {
                handle.set(&edited);
            }
            if let Some(instrument) = self.project.track_mut(track_id).and_then(|t| t.instrument.as_mut()) {
                instrument.multisampler = Some(edited);
            }
            self.dirty = true;
        }
    }
}

/// Build the MULTI-SAMPLER source for a graph node (studio_instrument_sources.rs).
fn build_multisampler_source(
    cache: &mut MultiSampleCache,
    handles: &mut HashMap<InstrumentKey, MultiSamplerHandle>,
    sample_rate: u32,
    key: InstrumentKey,
    state: &MultiSamplerState,
    wait: bool,
) -> Option<Source> {
    let set = cache.get(state.sfz.as_ref()?, wait)?;
    let handle = handles
        .entry(key)
        .or_insert_with(|| MultiSamplerShared::new(state))
        .clone();
    handle.set(state);
    Some(Source::SoundFont {
        instrument: Box::new(MultiSamplerInstrument::new(sample_rate, set, handle)),
    })
}

#[cfg(test)]
mod factory_tests {
    use super::*;
    use daw_core::content::{InstrumentDef, KitDef, KitPadDef};

    #[test]
    fn library_sample_async_decode_failure_reaches_the_status() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(44_100);
        let path = PathBuf::from("/tmp/broken-preview.wav");
        studio.library_selected = Some(format!("sample:{}", path.display()));
        let (send, receive) = mpsc::channel();
        studio.factory.previewer.loading = Some((path, receive));
        send.send(Err("invalid WAV".into())).unwrap();
        studio.poll_factory(&ctx);
        assert!(studio.status.contains("preview unavailable: invalid WAV"), "{}", studio.status);
    }

    #[test]
    fn double_clicking_factory_rows_never_changes_the_project() {
        use egui::{Event, PointerButton, RawInput};
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = Studio::with_sample_rate(44_100);
        studio.factory.kind = FactoryKind::All;
        studio.factory.library = Some(Arc::new(ContentLibrary {
            root: PathBuf::from("/test"),
            packs: vec![InstalledPack {
                dir: PathBuf::from("/test/p"),
                manifest: daw_core::content::PackManifest {
                    id: "p".into(), name: "Fixture".into(),
                    instruments: vec![InstrumentDef { name: "Test Piano".into(), sfz: "p.sfz".into(), family: "Keys".into(), preview_role: String::new() }],
                    kits: vec![KitDef { name: "Test Kit".into(), pads: vec![], mapping: String::new(), preview_role: String::new() }],
                    ..Default::default()
                },
                assets: vec![AssetRecord { id: "p:s".into(), name: "Test Sample".into(), path: "s.wav".into(), kind: "one-shot".into(), ..Default::default() }],
            }],
            errors: vec![],
        }));
        let before = studio.project.clone();
        let mut time = 0.0;
        for (label, expected) in [("Test Piano", FactoryRow::Instrument(0, 0)),
            ("Test Kit", FactoryRow::Kit(0, 0)), ("Test Sample", FactoryRow::Sound(0, 0))] {
            let mut frame = |events: Vec<Event>| {
                time += 0.05;
                ctx.run(RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 900.0))),
                    time: Some(time), events, ..Default::default()
                }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| studio.factory_browser(ui, ""));
                })
            };
            let output = frame(vec![]);
            let pos = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == label => Some(text.pos + Vec2::new(4.0, 5.0)),
                _ => None,
            }).unwrap_or_else(|| panic!("missing factory row {label}"));
            let _ = frame(vec![Event::PointerMoved(pos)]);
            for _ in 0..2 {
                let _ = frame(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
                let _ = frame(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
            }
            assert_eq!(studio.factory.selected, Some(expected), "click must select {label}");
            assert_eq!(studio.project, before, "double-clicking {label} must not insert content");
        }
    }

    #[test]
    fn a_preview_click_never_edits_the_project_or_compiles_a_graph() {
        let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut studio = Studio::new(&creation, None);
        let before = studio.project.clone();
        let revision = studio.history.revision();
        let compiles = studio.graph_compiles;
        let dirty = studio.dirty;
        studio.start_native_preview(daw_engine::NativeKind::Poly, 0);
        assert_eq!(studio.project, before);
        assert_eq!(studio.history.revision(), revision, "no undo step");
        assert_eq!(studio.graph_compiles, compiles, "no graph rebuild");
        assert_eq!(studio.dirty, dirty, "no dirty project");
        assert!(studio.status.contains("no preview"), "{}", studio.status);
        assert!(studio.factory.previewer.error.is_some());
    }

    #[test]
    fn preview_transport_keeps_its_item_stops_at_zero_and_loops_on_request() {
        let mut previewer = SamplePreviewer::default();
        let path = PathBuf::from("preview.ogg");
        previewer.track = Some(PreviewTrack {
            id: "native:rusty-syn-1:Mono Glide".into(),
            name: "SYN-1 · Mono Glide".into(),
            path: path.clone(),
            source_pack_root: None,
            presentation: None,
            hint: PreviewSoundHint::default(),
        });
        previewer.peaks = Some((path, Arc::from(vec![0.1_f32; 100]), 100));
        previewer.shared.playback.lock().unwrap().position = 40;
        assert_eq!(previewer.progress_fraction(), Some(0.4));
        previewer.set_loop(true);
        assert!(previewer.loop_enabled());
        previewer.stop();
        assert_eq!(previewer.shared.playback.lock().unwrap().position, 0);
        assert!(!previewer.is_playing());
        assert!(previewer.track().is_some(), "STOP keeps the item named for PLAY");
    }

    #[test]
    fn stopping_wins_over_an_in_flight_preview_callback() {
        let previewer = SamplePreviewer::default();
        let shared = &previewer.shared;
        // Hold the same guard a callback takes while it renders a block.
        let mut in_flight = shared.playback.lock().unwrap();
        in_flight.playing = true;
        in_flight.frames = Some(Arc::from([StereoFrame { left: 1.0, right: 1.0 }; 8]));
        let (stopping, started) = mpsc::channel();
        let (stopped, done) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                stopping.send(()).unwrap();
                shared.stop();
                stopped.send(()).unwrap();
            });
            started.recv().unwrap();
            let completed_before_callback = done.recv_timeout(Duration::from_millis(50));
            in_flight.position = 4;
            in_flight.playing = true;
            drop(in_flight);
            assert_eq!(completed_before_callback, Err(mpsc::RecvTimeoutError::Timeout));
            done.recv().unwrap();
        });
        let mut output = [1.0; 4];
        shared.render(&mut output, 2);
        assert_eq!(output, [0.0; 4]);
        assert_eq!(shared.playback.lock().unwrap().position, 0);
        assert!(!previewer.is_playing());
    }

    #[test]
    fn escape_cancels_a_preview_even_when_its_decode_is_ready() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(44_100);
        let (send, receive) = mpsc::channel();
        studio.factory.previewer.loading = Some((PathBuf::from("preview.ogg"), receive));
        send.send(Ok(PreviewDecoded {
            frames: Arc::from([StereoFrame { left: 1.0, right: 1.0 }]),
            peaks: Arc::from(vec![1.0_f32]),
            tempo: None,
            matched: None,
        })).unwrap();
        let _ = ctx.run(egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        }, |ctx| studio.poll_factory(ctx));
        assert!(!studio.factory.previewer.is_active());
        assert_eq!(studio.status, "preview stopped");
    }

    #[test]
    fn preview_block_stops_at_the_end_and_wraps_only_when_looping() {
        let frames = [
            StereoFrame { left: 1.0, right: 2.0 },
            StereoFrame { left: 3.0, right: 4.0 },
        ];
        let mut position = 0;
        let mut data = [0.0_f32; 8];
        assert!(!fill_preview_block(&mut data, 2, &frames, 0.5, false, &mut position));
        assert_eq!(position, 2);
        assert_eq!(data, [0.5, 1.0, 1.5, 2.0, 0.0, 0.0, 0.0, 0.0]);
        let mut position = 0;
        let mut data = [0.0_f32; 8];
        assert!(fill_preview_block(&mut data, 2, &frames, 0.5, true, &mut position));
        assert_eq!(position, 2, "two full loops leave the cursor at the loop end");
        assert_eq!(data, [0.5, 1.0, 1.5, 2.0, 0.5, 1.0, 1.5, 2.0]);
        let mut position = 0;
        let mut mono = [0.0_f32; 4];
        assert!(fill_preview_block(&mut mono, 1, &frames, 1.0, true, &mut position));
        assert_eq!(mono, [1.0, 3.0, 1.0, 3.0]);
        let mut position = 0;
        let mut empty = [0.0_f32; 2];
        assert!(!fill_preview_block(&mut empty, 2, &[], 1.0, true, &mut position));
    }

    #[test]
    fn a_missing_preview_is_reported_without_fake_player_state() {
        let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut studio = Studio::new(&creation, None);
        studio.start_factory_preview_with("missing:id", "missing sound", None, PreviewSoundHint::default());
        assert!(studio.factory.previewer.track().is_none());
        assert!(!studio.factory.previewer.is_playing());
        assert!(studio.factory.previewer.error.as_deref().unwrap_or_default().contains("no preview generated"));
        assert!(studio.status.contains("no preview for missing sound"));
    }

    fn q18_plain_wav(
        tag: u16,
        channels: u16,
        rate: u32,
        bits: u16,
        frames: u32,
    ) -> Vec<u8> {
        let width = usize::from(bits).div_ceil(8).max(1);
        let frame_bytes = width * usize::from(channels).max(1);
        let data_bytes = frames as usize * frame_bytes;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&((4 + 28 + 8 + data_bytes) as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&20_u32.to_le_bytes());
        wav.extend_from_slice(&tag.to_le_bytes());
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate.saturating_mul(2)).to_le_bytes());
        wav.extend_from_slice(&((frame_bytes as u16).max(1)).to_le_bytes());
        wav.extend_from_slice(&bits.to_le_bytes());
        wav.extend_from_slice(&[0, 0, 0, 0]);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data_bytes as u32).to_le_bytes());
        for frame in 0..frames {
            let sample = ((frame as f32 * 0.12).sin() * 15_000.0) as i16;
            let bytes = sample.to_le_bytes();
            for channel in 0..channels.max(1) {
                for byte in 0..width {
                    wav.push(if byte < 2 { bytes[byte] } else if channel == 0 { 0 } else { bytes[0] });
                }
            }
        }
        wav
    }

    fn q18_plain_stereo_24bit_wav(rate: u32, frames: u32, amplitude: f64) -> Vec<u8> {
        let data_bytes = frames as usize * 6;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&((4 + 28 + 8 + data_bytes) as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&20_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * 6).to_le_bytes());
        wav.extend_from_slice(&6_u16.to_le_bytes());
        wav.extend_from_slice(&24_u16.to_le_bytes());
        wav.extend_from_slice(&[0, 0, 0, 0]);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data_bytes as u32).to_le_bytes());
        for frame in 0..frames {
            let phase = frame as f64 * 0.08;
            let left = (phase.sin() * amplitude * 8_388_607.0) as i32;
            let right = (phase.cos() * amplitude * 8_388_607.0) as i32;
            for sample in [left, right] {
                wav.extend_from_slice(&sample.to_le_bytes()[..3]);
            }
        }
        wav
    }

    fn q18_test_wav(path: &Path) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for frame in 0..4_800 {
            writer
                .write_sample(((frame as f32 * 0.08).sin() * 12_000.0) as i16)
                .unwrap();
        }
        writer.finalize().unwrap();
    }

    fn q18_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rusty-q18-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn q18_library(root: &Path) -> (ContentLibrary, PathBuf, PathBuf) {
        let ganjo_dir = root.join("ganjo");
        fs::create_dir_all(&ganjo_dir).unwrap();
        q18_test_wav(&ganjo_dir.join("tone.wav"));
        fs::write(ganjo_dir.join("ganjo.sfz"), "<region> sample=tone.wav key=60\n").unwrap();
        let kit_dir = root.join("octal-house-core");
        fs::create_dir_all(&kit_dir).unwrap();
        q18_test_wav(&kit_dir.join("kick.wav"));
        let library = ContentLibrary {
            root: root.to_path_buf(),
            packs: vec![
                InstalledPack {
                    dir: ganjo_dir.clone(),
                    manifest: daw_core::content::PackManifest {
                        id: "ganjo".into(),
                        name: "Ganjo".into(),
                        instruments: vec![InstrumentDef {
                            name: "ganjo".into(),
                            sfz: "ganjo.sfz".into(),
                            family: "Guitar".into(),
                            preview_role: String::new(),
                        }],
                        ..Default::default()
                    },
                    assets: Vec::new(),
                },
                InstalledPack {
                    dir: kit_dir.clone(),
                    manifest: daw_core::content::PackManifest {
                        id: "octal-house-core".into(),
                        name: "Octal".into(),
                        kits: vec![KitDef {
                            name: "Octal House 1".into(),
                            pads: vec![KitPadDef {
                                note: 36,
                                path: "kick.wav".into(),
                                role: "kick".into(),
                                choke: None,
                            }],
                            mapping: String::new(),
                            preview_role: String::new(),
                        }],
                        ..Default::default()
                    },
                    assets: Vec::new(),
                },
            ],
            errors: Vec::new(),
        };
        (library, ganjo_dir, kit_dir)
    }

    fn settle_raw_preview(studio: &mut Studio) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while studio.factory.previewer.is_resolving_raw() {
            studio.poll_preview_fallback();
            if !studio.factory.previewer.is_resolving_raw() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "raw fallback resolution timed out"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn settle_preview_decode(studio: &mut Studio, ctx: &egui::Context) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while studio.factory.previewer.is_loading() {
            studio.poll_factory(ctx);
            if !studio.factory.previewer.is_loading() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "preview decode worker completion timed out"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn load_preview_manifest_distinguishes_missing_and_corrupt_manifest() {
        let root = q18_temp_dir("manifest");
        let (missing, error) = load_preview_manifest(&root);
        assert!(missing.items.is_empty());
        assert!(
            error.is_none(),
            "an absent previews folder is not a broken manifest"
        );
        fs::create_dir_all(root.join("previews")).unwrap();
        fs::write(root.join("previews/manifest.json"), "{not json").unwrap();
        let (corrupt, error) = load_preview_manifest(&root);
        assert!(corrupt.items.is_empty());
        assert!(
            error.as_deref().unwrap_or_default().contains("Parse"),
            "{error:?}"
        );
        let link_root = q18_temp_dir("manifest-link");
        fs::create_dir_all(link_root.join("previews")).unwrap();
        std::os::unix::fs::symlink(
            link_root.join("defaults-to-missing-target"),
            link_root.join("previews/manifest.json"),
        )
        .unwrap();
        let (broken_link, error) = load_preview_manifest(&link_root);
        assert!(broken_link.items.is_empty());
        assert!(
            error.as_deref().unwrap_or_default().contains("Read"),
            "an existing broken manifest link must not look absent: {error:?}"
        );
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&link_root);
    }

    #[test]
    fn accepted_instrument_and_kit_rows_fall_back_to_raw_source_when_previews_are_missing() {
        let root = q18_temp_dir("raw-fallback");
        let (library, ganjo_dir, kit_dir) = q18_library(&root);
        let mut studio = Studio::with_sample_rate(48_000);
        studio.factory.library = Some(Arc::new(library));
        studio.factory.previews = Some(Arc::new(PreviewManifest::default()));
        studio.preview_factory_row(FactoryRow::Instrument(0, 0));
        assert!(
            studio.factory.previewer.is_resolving_raw(),
            "raw lookup must run off the UI thread first"
        );
        settle_raw_preview(&mut studio);
        let track = studio
            .factory
            .previewer
            .track()
            .expect("accepted instrument fallback");
        assert_eq!(track.id, "ganjo:instrument:ganjo.sfz");
        assert_eq!(
            track.path,
            ganjo_dir.join("tone.wav").canonicalize().unwrap()
        );
        assert_eq!(
            track.source_pack_root,
            Some(ganjo_dir.canonicalize().unwrap())
        );
        assert!(
            studio.status.contains("no generated preview"),
            "{}",
            studio.status
        );
        studio.preview_factory_row(FactoryRow::Kit(1, 0));
        settle_raw_preview(&mut studio);
        let track = studio
            .factory
            .previewer
            .track()
            .expect("kit raw pad fallback");
        assert_eq!(track.id, "octal-house-core:kit:Octal House 1");
        assert_eq!(track.path, kit_dir.join("kick.wav").canonicalize().unwrap());
        assert_eq!(
            track.source_pack_root,
            Some(kit_dir.canonicalize().unwrap())
        );
        assert!(
            studio.status.contains("no generated preview"),
            "{}",
            studio.status
        );
        drop(studio);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejected_instrument_row_gets_no_generated_or_raw_audio_and_stops_prior_preview() {
        let rejected = RecordedCatalogue::embedded()
            .patches()
            .iter()
            .find(|patch| !patch.accepted)
            .expect("a non-accepted catalogue row")
            .clone();
        let root = q18_temp_dir("rejected-row");
        let dir = root.join(&rejected.pack_id);
        fs::create_dir_all(&dir).unwrap();
        let rejected_id = instrument_id(&rejected.pack_id, &rejected.sfz_path);
        let stale_rel = "previews/rejected-stale.ogg";
        fs::create_dir_all(root.join("previews")).unwrap();
        fs::write(root.join(stale_rel), b"legacy preview audio").unwrap();
        let library = ContentLibrary {
            root: root.clone(),
            packs: vec![InstalledPack {
                dir: dir.clone(),
                manifest: daw_core::content::PackManifest {
                    id: rejected.pack_id.clone(),
                    name: "Unaccepted".into(),
                    instruments: vec![InstrumentDef {
                        name: "unaccepted".into(),
                        sfz: rejected.sfz_path.clone(),
                        family: "Keys".into(),
                        preview_role: String::new(),
                    }],
                    ..Default::default()
                },
                assets: Vec::new(),
            }],
            errors: Vec::new(),
        };
        let mut studio = Studio::with_sample_rate(48_000);
        studio.factory.library = Some(Arc::new(library));
        studio.factory.previews = Some(Arc::new(PreviewManifest {
            items: vec![PreviewItem {
                id: rejected_id.clone(),
                path: stale_rel.into(),
                fingerprint: "0123456789abcdef".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        studio.factory.previewer.track = Some(PreviewTrack {
            id: "previous".into(),
            name: "Previous".into(),
            path: root.join("previous.ogg"),
            source_pack_root: None,
            presentation: None,
            hint: PreviewSoundHint::default(),
        });
        studio.factory.previewer.shared.playback.lock().unwrap().playing = true;
        studio.preview_factory_row(FactoryRow::Instrument(0, 0));
        assert!(
            studio.factory.previewer.track().is_none(),
            "rejected row must clear the previous audition"
        );
        assert!(!studio.factory.previewer.is_playing());
        assert!(!studio.factory.previewer.is_resolving_raw());
        assert!(
            studio
                .factory
                .previewer
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("not an accepted recorded patch"),
            "{:?}",
            studio.factory.previewer.error
        );
        assert!(studio.status.contains("no preview for"), "{}", studio.status);
        drop(studio);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn generated_preview_is_used_before_the_instrument_raw_fallback() {
        let root = q18_temp_dir("precedence");
        let (library, ganjo_dir, _kit_dir) = q18_library(&root);
        let generated = root.join("previews/ganjo-custom.wav");
        fs::create_dir_all(generated.parent().unwrap()).unwrap();
        q18_test_wav(&generated);
        // An unavailable raw mapping must not be consulted when the generated
        // preview is already ready.
        fs::remove_file(ganjo_dir.join("ganjo.sfz")).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.factory.library = Some(Arc::new(library));
        studio.factory.previews = Some(Arc::new(PreviewManifest {
            items: vec![PreviewItem {
                id: "ganjo:instrument:ganjo.sfz".into(),
                path: "previews/ganjo-custom.wav".into(),
                fingerprint: "0123456789abcdef".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        studio.factory.previewer.test_stream_ready = true;
        studio.preview_factory_row(FactoryRow::Instrument(0, 0));
        let track = studio.factory.previewer.track().expect("generated preview");
        assert_eq!(track.id, "ganjo:instrument:ganjo.sfz");
        assert_eq!(track.path, generated);
        assert!(studio.status.contains("loading preview"), "{}", studio.status);
        assert!(!studio.status.contains("playing"), "{}", studio.status);
        assert!(!studio.factory.previewer.is_resolving_raw());
        assert!(studio.factory.previewer.raw_worker.is_none());
        drop(studio);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn raw_fallback_resolution_cancels_and_keeps_the_newest_request() {
        let root = q18_temp_dir("raw-async");
        let (library, _ganjo_dir, kit_dir) = q18_library(&root);
        let mut studio = Studio::with_sample_rate(48_000);
        studio.factory.library = Some(Arc::new(library));
        studio.factory.previews = Some(Arc::new(PreviewManifest::default()));
        studio.preview_factory_row(FactoryRow::Instrument(0, 0));
        assert!(studio.factory.previewer.is_resolving_raw());
        studio.preview_factory_row(FactoryRow::Kit(1, 0));
        settle_raw_preview(&mut studio);
        let track = studio
            .factory
            .previewer
            .track()
            .expect("newest raw resolution");
        assert_eq!(track.id, "octal-house-core:kit:Octal House 1");
        assert_eq!(track.path, kit_dir.join("kick.wav").canonicalize().unwrap());
        studio.preview_factory_row(FactoryRow::Instrument(0, 0));
        studio.factory.previewer.stop();
        assert!(!studio.factory.previewer.is_resolving_raw());
        assert!(!studio.poll_preview_fallback());
        assert!(
            studio.factory.previewer.track().is_none(),
            "cancelled raw resolution never lands"
        );
        drop(studio);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn raw_fallback_rejects_escapes_unreadable_mappings_and_missing_includes() {
        let root = q18_temp_dir("source-errors");
        let pack_dir = root.join("ganjo");
        fs::create_dir_all(&pack_dir).unwrap();
        let outside = root.join("outside.wav");
        q18_test_wav(&outside);
        std::os::unix::fs::symlink(&outside, pack_dir.join("escape.wav")).unwrap();
        fs::write(
            pack_dir.join("ganjo.sfz"),
            "<region> sample=escape.wav key=60\n",
        )
        .unwrap();
        let inst = InstrumentDef {
            name: "ganjo".into(),
            sfz: "ganjo.sfz".into(),
            family: "Guitar".into(),
            preview_role: String::new(),
        };
        let installed = InstalledPack {
            dir: pack_dir.clone(),
            manifest: daw_core::content::PackManifest {
                id: "ganjo".into(),
                name: "Ganjo".into(),
                instruments: vec![inst.clone()],
                ..Default::default()
            },
            assets: Vec::new(),
        };
        let never = PreviewAtomicBool::new(false);
        let result = resolve_instrument_raw_fallback(&installed, &inst, &never);
        assert!(
            matches!(&result, RawFallbackResult::Error(message) if message.contains("escapes the content pack")),
            "{result:?}"
        );
        fs::write(pack_dir.join("ganjo.sfz"), [0xff_u8, 0xfe, 0xfd]).unwrap();
        let result = resolve_instrument_raw_fallback(&installed, &inst, &never);
        assert!(
            matches!(&result, RawFallbackResult::Error(message) if message.contains("cannot read instrument mapping")),
            "{result:?}"
        );
        q18_test_wav(&pack_dir.join("tone.wav"));
        fs::write(
            pack_dir.join("ganjo.sfz"),
            "#include \"missing.inc\"\n<region> sample=tone.wav key=60\n",
        )
        .unwrap();
        let result = resolve_instrument_raw_fallback(&installed, &inst, &never);
        assert!(
            matches!(&result, RawFallbackResult::Error(message) if message.contains("include is unavailable") && message.contains("missing include")),
            "{result:?}"
        );
        let outside_include = root.join("outside.inc");
        fs::write(&outside_include, "<region> sample=tone.wav key=60\n").unwrap();
        std::os::unix::fs::symlink(&outside_include, pack_dir.join("escape.inc")).unwrap();
        fs::write(
            pack_dir.join("ganjo.sfz"),
            "#include \"escape.inc\"\n<region> sample=tone.wav key=60\n",
        )
        .unwrap();
        let result = resolve_instrument_raw_fallback(&installed, &inst, &never);
        assert!(
            matches!(&result, RawFallbackResult::Error(message) if message.contains("include escapes the content pack")),
            "{result:?}"
        );
        let kit_dir = root.join("octal-house-core");
        fs::create_dir_all(&kit_dir).unwrap();
        std::os::unix::fs::symlink(&outside, kit_dir.join("escape.wav")).unwrap();
        let kit = KitDef {
            name: "Kit".into(),
            pads: vec![KitPadDef {
                note: 36,
                path: "escape.wav".into(),
                role: "kick".into(),
                choke: None,
            }],
            mapping: String::new(),
            preview_role: String::new(),
        };
        let kit_pack = InstalledPack {
            dir: kit_dir,
            manifest: daw_core::content::PackManifest {
                id: "octal-house-core".into(),
                name: "Octal".into(),
                kits: vec![kit.clone()],
                ..Default::default()
            },
            assets: Vec::new(),
        };
        let result = resolve_kit_raw_fallback(&kit_pack, &kit, &never);
        assert!(
            matches!(&result, RawFallbackResult::Error(message) if message.contains("kit pad escapes the content pack")),
            "{result:?}"
        );
        // In-pack symlink is validated and delivered as its canonical path.
        let inside_link = pack_dir.join("link.wav");
        std::os::unix::fs::symlink(pack_dir.join("tone.wav"), &inside_link).unwrap();
        fs::write(
            pack_dir.join("ganjo.sfz"),
            "<region> sample=link.wav key=60\n",
        )
        .unwrap();
        let result = resolve_instrument_raw_fallback(&installed, &inst, &never);
        let expected = pack_dir.join("tone.wav").canonicalize().unwrap();
        let pack_root = pack_dir.canonicalize().unwrap();
        assert!(
            matches!(&result, RawFallbackResult::Audio(audio) if audio.path == expected && audio.pack_root == pack_root),
            "{result:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn plain_wav_with_20_byte_fmt_chunk_decodes_audible_preview_frames() {
        let root = q18_temp_dir("fmt20-wav");
        let path = root.join("ball-whistle.wav");
        let frames = 4_800_u32;
        let data_bytes = frames * 2;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(4 + 28 + 8 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&20_u32.to_le_bytes()); // length Symphonia rejects
        wav.extend_from_slice(&1_u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1_u16.to_le_bytes()); // mono
        wav.extend_from_slice(&44_100_u32.to_le_bytes());
        wav.extend_from_slice(&88_200_u32.to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(&[0, 0, 0, 0]);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        for frame in 0..frames {
            let sample = ((frame as f32 * 0.12).sin() * 15_000.0) as i16;
            wav.extend_from_slice(&sample.to_le_bytes());
        }
        fs::write(&path, wav).unwrap();
        let decoded = decode_preview(&path, 48_000, None).expect("20-byte fmt WAV decodes");
        assert!(decoded.frames.len() > 4_000, "{}", decoded.frames.len());
        let peak = decoded
            .frames
            .iter()
            .fold(0.0_f32, |peak, frame| peak.max(frame.left.abs().max(frame.right.abs())));
        assert!(peak > 0.1, "peak {peak}");
        assert!(decoded.peaks.iter().any(|peak| *peak > 0.1));
        let cancel = PreviewAtomicBool::new(true);
        let cancelled = decode_preview_job(&path, 48_000, None, &cancel);
        assert!(matches!(cancelled, Err(PreviewFailure::Cancelled)));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn plain_wav_fallback_rejects_unbounded_formats_and_cancels_during_resampling() {
        let root = q18_temp_dir("fmt20-bounds");
        // Unsupported channel count is rejected before allocating a frame buffer.
        let channels = root.join("channels.wav");
        fs::write(&channels, q18_plain_wav(1, 3, 48_000, 16, 120)).unwrap();
        let error = match decode_preview(&channels, 48_000, None) {
            Err(error) => error,
            Ok(_) => panic!("unsupported channel count must fail"),
        };
        assert!(error.contains("unsupported channel count"), "{error}");
        // Unsupported sample width is rejected before conversion.
        let width = root.join("width.wav");
        fs::write(&width, q18_plain_wav(1, 1, 48_000, 12, 120)).unwrap();
        let error = match decode_preview(&width, 48_000, None) {
            Err(error) => error,
            Ok(_) => panic!("unsupported sample width must fail"),
        };
        assert!(error.contains("unsupported sample format"), "{error}");
        // Malformed rate ratio fails through the existing workspace guard.
        let ratio = root.join("ratio.wav");
        fs::write(&ratio, q18_plain_wav(1, 1, 1, 16, 120)).unwrap();
        let error = match decode_preview(&ratio, 48_000, None) {
            Err(error) => error,
            Ok(_) => panic!("malformed sample-rate ratio must fail"),
        };
        assert!(error.contains("sample rate"), "{error}");
        // Mid-conversion cancellation stops a long 20-byte-fmt resampling job.
        let long = root.join("long-resample.wav");
        fs::write(&long, q18_plain_wav(1, 1, 44_100, 16, 20_000)).unwrap();
        let cancel = PreviewAtomicBool::new(false);
        let mut chunks = 0_usize;
        let mut delivered_frames = 0_usize;
        let mut consume = |frames: &[StereoFrame]| -> Result<(), daw_engine::AudioLoadError> {
            chunks += 1;
            delivered_frames += frames.len();
            cancel.store(true, Ordering::Release);
            Ok(())
        };
        let result = decode_plain_wav_preview(
            std::fs::File::open(&long).unwrap(),
            48_000,
            &cancel,
            &mut consume,
        );
        let error = result.expect_err("cancellation during conversion must stop the fallback");
        assert!(error.to_string().contains("preview cancelled"), "{error}");
        assert_eq!(chunks, 1, "the first converted chunk requested cancellation");
        assert!(delivered_frames > 0);
        // Control: the same file without cancellation exceeds one chunk and decodes.
        let mut decoded = 0_usize;
        let never = PreviewAtomicBool::new(false);
        let mut consume = |frames: &[StereoFrame]| -> Result<(), daw_engine::AudioLoadError> {
            decoded += frames.len();
            Ok(())
        };
        decode_plain_wav_preview(
            std::fs::File::open(&long).unwrap(),
            48_000,
            &never,
            &mut consume,
        )
        .unwrap();
        assert!(decoded > delivered_frames);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn open_file_identity_survives_replacement_between_decoder_attempts() {
        let root = q18_temp_dir("open-identity");
        let in_pack = root.join("in-pack.wav");
        let external = root.join("external.wav");
        fs::write(&in_pack, q18_plain_stereo_24bit_wav(44_100, 4_800, 0.25)).unwrap();
        fs::write(&external, q18_plain_wav(1, 1, 48_000, 16, 2_400)).unwrap();
        let file = std::fs::File::open(&in_pack).unwrap();
        let cancel = PreviewAtomicBool::new(false);
        let replaced = std::cell::Cell::new(false);
        let decoded = decode_preview_file_with(&file, &in_pack, 48_000, None, &cancel, || {
            fs::remove_file(&in_pack).unwrap();
            std::os::unix::fs::symlink(&external, &in_pack).unwrap();
            replaced.set(true);
        })
        .expect("fallback must decode the originally opened in-pack descriptor");
        assert!(
            replaced.get(),
            "the decoder attempts were split by replacement"
        );
        assert!(
            decoded.frames.len() > 4_000,
            "original 44.1k source resampled to {} frames",
            decoded.frames.len()
        );
        let external_decoded = decode_preview(&in_pack, 48_000, None).unwrap();
        assert!(
            external_decoded.frames.len() < 3_000,
            "replacement external source is shorter ({} frames)",
            external_decoded.frames.len()
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn named_pipe_mapping_does_not_block_superseding_raw_lookup() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let root = q18_temp_dir("mapping-fifo");
        let (library, ganjo_dir, _kit_dir) = q18_library(&root);
        let sfz = ganjo_dir.join("ganjo.sfz");
        fs::remove_file(&sfz).unwrap();
        let c_path = CString::new(sfz.as_os_str().as_bytes()).unwrap();
        let created = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
        assert_eq!(created, 0, "mkfifo for test mapping");
        let mut studio = Studio::with_sample_rate(48_000);
        studio.factory.library = Some(Arc::new(library));
        studio.factory.previews = Some(Arc::new(PreviewManifest::default()));
        let (opened_tx, opened_rx) = mpsc::channel();
        set_text_read_hook(sfz.clone(), opened_tx);
        studio.preview_factory_row(FactoryRow::Instrument(0, 0));
        opened_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("first lookup must actually attempt to open the FIFO mapping");
        clear_text_read_hook();
        studio.preview_factory_row(FactoryRow::Kit(1, 0));
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while studio.factory.previewer.is_resolving_raw() && std::time::Instant::now() < deadline {
            studio.poll_preview_fallback();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            !studio.factory.previewer.is_resolving_raw(),
            "superseding valid lookup must finish after non-regular mapping is rejected"
        );
        let track = studio
            .factory
            .previewer
            .track()
            .expect("superseding kit lookup delivered");
        assert_eq!(track.id, "octal-house-core:kit:Octal House 1");
        drop(studio);
        fs::remove_file(&sfz).unwrap();

        // Oversized mapping files are rejected before reading unbounded content.
        let (library, ganjo_dir, _kit_dir) = q18_library(&root);
        let installed = &library.packs[0];
        let inst = &installed.manifest.instruments[0];
        let sfz = ganjo_dir.join("ganjo.sfz");
        let oversized = std::fs::File::create(&sfz).unwrap();
        oversized.set_len(MAX_SFZ_READ_BYTES as u64 + 1).unwrap();
        let never = PreviewAtomicBool::new(false);
        let result = resolve_instrument_raw_fallback(installed, inst, &never);
        assert!(
            matches!(&result, RawFallbackResult::Error(message) if message.contains("exceeds")),
            "{result:?}"
        );
        drop(oversized);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mapping_and_include_open_validate_the_actual_descriptor_boundary() {
        let root = q18_temp_dir("mapping-descriptor-swap");
        let pack = root.join("pack");
        fs::create_dir_all(pack.join("sub")).unwrap();
        let outside = root.join("outside.sfz");
        fs::write(&outside, "<region> sample=external.wav key=60\n").unwrap();
        let mapping = pack.join("mapping.sfz");
        fs::write(&mapping, "<region> sample=internal.wav key=60\n").unwrap();
        let include = pack.join("sub/inc.sfz");
        fs::write(&include, "<region> sample=internal.wav key=60\n").unwrap();
        let pack_root = pack.canonicalize().unwrap();
        let never = PreviewAtomicBool::new(false);
        let mut budget = MAX_SFZ_READ_BYTES * 4;
        assert!(
            read_regular_text_bounded(
                &mapping,
                &pack_root,
                MAX_SFZ_READ_BYTES,
                &mut budget,
                &never
            )
            .unwrap()
            .contains("internal.wav")
        );

        // Simulate a path replaced after canonical validation: mapping and
        // include opens must verify the actual descriptor, never consume the
        // outside file.
        fs::remove_file(&mapping).unwrap();
        std::os::unix::fs::symlink(&outside, &mapping).unwrap();
        let mut budget = MAX_SFZ_READ_BYTES * 4;
        let error = read_regular_text_bounded(
            &mapping,
            &pack_root,
            MAX_SFZ_READ_BYTES,
            &mut budget,
            &never,
        )
        .unwrap_err();
        assert!(error.contains("escapes the content pack"), "{error}");

        let outside_dir = root.join("outside-dir");
        fs::create_dir_all(&outside_dir).unwrap();
        fs::write(
            outside_dir.join("inc.sfz"),
            "<region> sample=external.wav key=60\n",
        )
        .unwrap();
        fs::remove_dir_all(pack.join("sub")).unwrap();
        std::os::unix::fs::symlink(&outside_dir, pack.join("sub")).unwrap();
        let mut budget = MAX_SFZ_READ_BYTES * 4;
        let error = read_regular_text_bounded(
            &include,
            &pack_root,
            MAX_SFZ_READ_BYTES,
            &mut budget,
            &never,
        )
        .unwrap_err();
        assert!(error.contains("escapes the content pack"), "{error}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn raw_fallback_replay_revalidates_pack_boundary_off_ui_thread() {
        let root = q18_temp_dir("raw-boundary-replay");
        let pack = root.join("pack");
        fs::create_dir_all(&pack).unwrap();
        let sample = pack.join("tone.wav");
        q18_test_wav(&sample);
        let outside = root.join("outside.wav");
        q18_test_wav(&outside);
        let installed = InstalledPack {
            dir: pack.clone(),
            manifest: daw_core::content::PackManifest {
                id: "ganjo".into(),
                name: "Ganjo".into(),
                ..Default::default()
            },
            assets: Vec::new(),
        };
        let inst = InstrumentDef {
            name: "ganjo".into(),
            sfz: "ganjo.sfz".into(),
            family: "Guitar".into(),
            preview_role: String::new(),
        };
        fs::write(pack.join("ganjo.sfz"), "<region> sample=tone.wav key=60\n").unwrap();
        let never = PreviewAtomicBool::new(false);
        let RawFallbackResult::Audio(audio) = resolve_instrument_raw_fallback(&installed, &inst, &never)
        else {
            panic!("accepted raw fallback must resolve");
        };
        assert_eq!(audio.path, sample.canonicalize().unwrap());
        assert_eq!(audio.pack_root, pack.canonicalize().unwrap());
        let make_job = |path: PathBuf, pack_root: PathBuf| {
            let (sender, receiver) = mpsc::channel();
            (
                PreviewJob {
                    path,
                    source_pack_root: Some(pack_root),
                    rate: 48_000,
                    tempo_match: None,
                    cancel: Arc::new(PreviewAtomicBool::new(false)),
                    result: sender,
                },
                receiver,
            )
        };
        // Control: the resolved in-pack source decodes through the worker.
        let (job, receiver) = make_job(audio.path.clone(), audio.pack_root.clone());
        execute_preview_job(&job);
        assert!(receiver.try_recv().unwrap().is_ok());
        // Stop then replace the canonical in-pack sample with an external symlink.
        fs::remove_file(&audio.path).unwrap();
        std::os::unix::fs::symlink(&outside, &audio.path).unwrap();
        let (job, receiver) = make_job(audio.path.clone(), audio.pack_root.clone());
        execute_preview_job(&job);
        let error = match receiver.try_recv().unwrap() {
            Err(error) => error,
            Ok(_) => panic!("external symlink must be rejected"),
        };
        assert!(
            error.contains("raw preview source is not a regular file")
                || error.contains("escapes the content pack"),
            "{error}"
        );
        assert!(outside.is_file(), "external source remains untouched");
        // A symlinked parent directory escaping the pack is also rejected.
        fs::remove_file(&audio.path).unwrap();
        let outside_pack = root.join("outside-pack");
        fs::create_dir_all(&outside_pack).unwrap();
        q18_test_wav(&outside_pack.join("tone.wav"));
        fs::remove_file(pack.join("ganjo.sfz")).unwrap();
        fs::remove_dir(&pack).unwrap();
        std::os::unix::fs::symlink(&outside_pack, &pack).unwrap();
        let (job, receiver) = make_job(audio.path.clone(), audio.pack_root.clone());
        execute_preview_job(&job);
        let error = match receiver.try_recv().unwrap() {
            Err(error) => error,
            Ok(_) => panic!("escaping parent symlink must be rejected"),
        };
        assert!(error.contains("escapes the content pack"), "{error}");
        fs::remove_file(&pack).unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn raw_preview_status_distinguishes_loading_playback_and_terminal_failure() {
        let ctx = eg_test_context();
        let root = q18_temp_dir("raw-status");
        let (library, ganjo_dir, _kit_dir) = q18_library(&root);
        let manifest = PreviewManifest {
            items: vec![PreviewItem {
                id: "ganjo:instrument:ganjo.sfz".into(),
                path: "previews/missing-ganjo.ogg".into(),
                fingerprint: "0123456789abcdef".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut studio = Studio::with_sample_rate(48_000);
        studio.factory.library = Some(Arc::new(library.clone()));
        studio.factory.previews = Some(Arc::new(manifest.clone()));
        studio.factory.previewer.test_stream_ready = true;

        // Initial mapping delivery is loading, not claimed playback. The
        // actual decode worker then promotes it to playing on success.
        studio.preview_factory_row(FactoryRow::Instrument(0, 0));
        settle_raw_preview(&mut studio);
        let track = studio.factory.previewer.track().cloned().expect("track");
        let presentation = track.presentation.clone().expect("raw presentation");
        assert!(
            presentation.loading_status.contains("loading raw preview")
                && presentation.loading_status.contains("preview file missing"),
            "{}",
            presentation.loading_status
        );
        assert!(
            !studio.status.contains("playing raw source")
                && !studio.status.contains("auditioning")
                && studio.status.contains("loading raw preview"),
            "{}",
            studio.status
        );
        settle_preview_decode(&mut studio, &ctx);
        assert!(
            studio.status.contains("playing raw preview")
                && studio.status.contains("preview file missing"),
            "{}",
            studio.status
        );
        assert!(!studio.status.contains("loading"), "{}", studio.status);

        // Actually decode an undecodable raw WAV through the worker; its
        // terminal failure reaches Studio.status with generated diagnostics.
        let tone = ganjo_dir.join("tone.wav");
        fs::write(&tone, b"not a decodable wav").unwrap();
        let mut failure_studio = Studio::with_sample_rate(48_000);
        failure_studio.factory.library = Some(Arc::new(library));
        failure_studio.factory.previews = Some(Arc::new(manifest));
        failure_studio.factory.previewer.test_stream_ready = true;
        failure_studio.preview_factory_row(FactoryRow::Instrument(0, 0));
        settle_raw_preview(&mut failure_studio);
        assert!(
            failure_studio.status.contains("loading raw preview"),
            "{}",
            failure_studio.status
        );
        settle_preview_decode(&mut failure_studio, &ctx);
        assert!(
            failure_studio.status.contains("raw preview failed"),
            "{}",
            failure_studio.status
        );
        assert!(
            failure_studio
                .status
                .contains("preview file is missing"),
            "{}",
            failure_studio.status
        );
        assert!(
            !failure_studio.status.contains("playing")
                && !failure_studio.status.contains("loading"),
            "{}",
            failure_studio.status
        );
        let error = failure_studio
            .factory
            .previewer
            .error
            .clone()
            .unwrap_or_default();
        assert!(error.contains("preview file is missing"), "{error}");
        assert!(
            error.contains("audio input") || error.contains("audio decoder"),
            "{error}"
        );
        drop(studio);
        drop(failure_studio);
        let _ = fs::remove_dir_all(&root);
    }

    fn fmt20_wav(rate: u32, declared_frames: u32, present_frames: u32) -> Vec<u8> {
        let declared_data = declared_frames * 2;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(4 + 28 + 8 + declared_data).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&20_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * 2).to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(&[0, 0, 0, 0]);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&declared_data.to_le_bytes());
        for frame in 0..present_frames {
            let sample = ((frame as f32 * 0.08).sin() * 15_000.0) as i16;
            wav.extend_from_slice(&sample.to_le_bytes());
        }
        wav
    }

    #[test]
    fn plain_wav_fallback_rejects_truncated_data_but_keeps_prefix_completion() {
        let root = q18_temp_dir("wav-truncated");
        // Declared data extends beyond the file after a complete initial chunk.
        let truncated = root.join("truncated.wav");
        fs::write(&truncated, fmt20_wav(8_000, 100_000, 5_000)).unwrap();
        let error = match decode_preview(&truncated, 48_000, None) {
            Err(error) => error,
            Ok(_) => panic!("truncated WAV must fail decoding"),
        };
        assert!(error.contains("truncated data chunk"), "{error}");

        // Control: the same declared length is accepted when the file really
        // contains all declared audio.
        let complete = root.join("complete.wav");
        fs::write(&complete, fmt20_wav(8_000, 5_000, 5_000)).unwrap();
        assert!(decode_preview(&complete, 48_000, None).is_ok());

        // Intentional 60-second prefix completion stops before a later
        // truncated tail only because the preview limit was reached.
        let prefix = root.join("prefix.wav");
        fs::write(&prefix, fmt20_wav(8_000, 600_000, 500_000)).unwrap();
        let never = PreviewAtomicBool::new(false);
        let mut decoded = 0_usize;
        let mut consume = |frames: &[StereoFrame]| -> Result<(), daw_engine::AudioLoadError> {
            decoded += frames.len();
            Ok(())
        };
        decode_plain_wav_preview(
            std::fs::File::open(&prefix).unwrap(),
            8_000,
            &never,
            &mut consume,
        )
        .unwrap();
        assert_eq!(decoded, 8_000 * MAX_PREVIEW_SECONDS);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn generated_and_ordinary_factory_auditions_report_actual_worker_and_stream_failures() {
        let ctx = eg_test_context();

        // An existing but undecodable generated preview must not remain
        // "previewing" after the real decode worker fails.
        let generated_root = q18_temp_dir("generated-bad-worker");
        let bad_ogg = generated_root.join("previews/ganjo/bad.ogg");
        fs::create_dir_all(bad_ogg.parent().unwrap()).unwrap();
        fs::write(&bad_ogg, b"not an Ogg Vorbis preview").unwrap();
        let generated_id = "ganjo:instrument:ganjo.sfz";
        let mut generated = Studio::with_sample_rate(48_000);
        generated.factory.library = Some(Arc::new(ContentLibrary {
            root: generated_root.clone(),
            packs: Vec::new(),
            errors: Vec::new(),
        }));
        generated.factory.previews = Some(Arc::new(PreviewManifest {
            items: vec![PreviewItem {
                id: generated_id.into(),
                path: "previews/ganjo/bad.ogg".into(),
                fingerprint: "0123456789abcdef".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        generated.factory.previewer.test_stream_ready = true;
        generated.start_factory_preview_with(
            generated_id,
            "Ganjo",
            None,
            PreviewSoundHint::default(),
        );
        assert!(
            generated.status.contains("loading preview")
                && !generated.status.contains("previewing")
                && !generated.status.contains("playing"),
            "{}",
            generated.status
        );
        settle_preview_decode(&mut generated, &ctx);
        assert!(
            generated.status.contains("preview playback failed")
                && !generated.status.contains("playing")
                && !generated.status.contains("loading"),
            "{}",
            generated.status
        );
        let error = generated
            .factory
            .previewer
            .error
            .clone()
            .unwrap_or_default();
        assert!(
            error.contains("audio input") || error.contains("audio decoder"),
            "{error}"
        );

        // An ordinary factory one-shot with a missing generated preview and
        // an existing but undecodable raw file follows the same status path.
        let sound_root = q18_temp_dir("sound-bad-worker");
        let pack_dir = sound_root.join("p");
        fs::create_dir_all(&pack_dir).unwrap();
        fs::write(pack_dir.join("bad.wav"), b"not a decodable wav").unwrap();
        let asset_id = "p:bad";
        let mut sound = Studio::with_sample_rate(48_000);
        sound.factory.library = Some(Arc::new(ContentLibrary {
            root: sound_root.clone(),
            packs: vec![InstalledPack {
                dir: pack_dir,
                manifest: daw_core::content::PackManifest {
                    id: "p".into(),
                    name: "Fixture".into(),
                    ..Default::default()
                },
                assets: vec![AssetRecord {
                    id: asset_id.into(),
                    name: "Bad One Shot".into(),
                    path: "bad.wav".into(),
                    kind: "one-shot".into(),
                    ..Default::default()
                }],
            }],
            errors: Vec::new(),
        }));
        sound.factory.previews = Some(Arc::new(PreviewManifest {
            items: vec![PreviewItem {
                id: asset_id.into(),
                path: "previews/p/missing.ogg".into(),
                fingerprint: "0123456789abcdef".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        sound.factory.previewer.test_stream_ready = true;
        sound.preview_factory_row(FactoryRow::Sound(0, 0));
        assert!(
            sound.status.contains("loading raw preview")
                && sound.status.contains("preview file missing")
                && !sound.status.contains("auditioning")
                && !sound.status.contains("playing"),
            "{}",
            sound.status
        );
        settle_preview_decode(&mut sound, &ctx);
        assert!(
            sound.status.contains("raw preview failed")
                && sound.status.contains("preview file missing")
                && !sound.status.contains("playing")
                && !sound.status.contains("loading"),
            "{}",
            sound.status
        );
        let error = sound
            .factory
            .previewer
            .error
            .clone()
            .unwrap_or_default();
        assert!(error.contains("preview file is missing"), "{error}");
        assert!(
            error.contains("audio input") || error.contains("audio decoder"),
            "{error}"
        );

        // A stream error while a raw audition is still loading reaches the
        // same failure presentation instead of leaving a stale claim.
        let stream_root = q18_temp_dir("stream-error-worker");
        let (library, _ganjo_dir, _kit_dir) = q18_library(&stream_root);
        let mut interrupted = Studio::with_sample_rate(48_000);
        interrupted.factory.library = Some(Arc::new(library));
        interrupted.factory.previews = Some(Arc::new(PreviewManifest::default()));
        interrupted.factory.previewer.test_stream_ready = true;
        interrupted.preview_factory_row(FactoryRow::Instrument(0, 0));
        settle_raw_preview(&mut interrupted);
        assert!(
            interrupted.status.contains("loading raw preview"),
            "{}",
            interrupted.status
        );
        interrupted
            .factory
            .previewer
            .stream_error
            .store(true, Ordering::Release);
        interrupted.poll_factory(&ctx);
        assert!(
            interrupted.status.contains("raw preview failed")
                && interrupted.status.contains("audio output stopped")
                && !interrupted.status.contains("playing")
                && !interrupted.status.contains("loading"),
            "{}",
            interrupted.status
        );

        // Starting a newer factory audition clears the older completion and
        // reports only the new request's loading/playing state.
        let supersede_root = q18_temp_dir("supersede-preview");
        let (library, ganjo_dir, _kit_dir) = q18_library(&supersede_root);
        let second_ogg = supersede_root.join("previews/second.ogg");
        fs::create_dir_all(second_ogg.parent().unwrap()).unwrap();
        let pcm: Vec<f32> = (0..4_800)
            .flat_map(|index| {
                let sample = (index as f32 * 0.08).sin() * 0.4;
                [sample, sample]
            })
            .collect();
        let ogg = daw_engine::preview_render::encode_ogg(&pcm, 48_000).unwrap();
        fs::write(&second_ogg, ogg).unwrap();
        let mut superseding = Studio::with_sample_rate(48_000);
        superseding.factory.library = Some(Arc::new(library));
        superseding.factory.previews = Some(Arc::new(PreviewManifest {
            items: vec![PreviewItem {
                id: "fixture:second".into(),
                path: "previews/second.ogg".into(),
                fingerprint: "0123456789abcdef".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        superseding.factory.previewer.test_stream_ready = true;
        superseding.start_factory_preview_with(
            "fixture:first",
            "First Sound",
            Some(ganjo_dir.join("tone.wav")),
            PreviewSoundHint::default(),
        );
        assert!(
            superseding.status.contains("loading raw preview"),
            "{}",
            superseding.status
        );
        superseding.start_factory_preview_with(
            "fixture:second",
            "Second Sound",
            None,
            PreviewSoundHint::default(),
        );
        assert!(
            superseding.status.contains("loading preview for Second Sound")
                && !superseding.status.contains("First Sound"),
            "{}",
            superseding.status
        );
        settle_preview_decode(&mut superseding, &ctx);
        assert!(
            superseding.status.contains("playing preview for Second Sound")
                && !superseding.status.contains("failed"),
            "{}",
            superseding.status
        );
        assert!(
            superseding
                .factory
                .previewer
                .track()
                .is_some_and(|track| track.id == "fixture:second")
        );

        drop(second_ogg);
        drop(generated);
        drop(sound);
        drop(interrupted);
        drop(superseding);
        let _ = fs::remove_dir_all(&generated_root);
        let _ = fs::remove_dir_all(&sound_root);
        let _ = fs::remove_dir_all(&stream_root);
        let _ = fs::remove_dir_all(&supersede_root);
    }

    #[test]
    fn missing_mapping_outcome_stays_terminal_if_source_appears_before_delivery() {
        let root = q18_temp_dir("missing-terminal");
        let (library, ganjo_dir, _kit_dir) = q18_library(&root);
        let sfz = ganjo_dir.join("ganjo.sfz");
        fs::remove_file(&sfz).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.factory.library = Some(Arc::new(library));
        studio.factory.previews = Some(Arc::new(PreviewManifest::default()));
        let (sender, receiver) = mpsc::channel();
        sender
            .send(RawFallbackResult::MissingSource(sfz.clone()))
            .unwrap();
        studio.factory.previewer.raw_fallback = Some(RawFallbackPending {
            id: "ganjo:instrument:ganjo.sfz".into(),
            name: "Ganjo ganjo".into(),
            hint: PreviewSoundHint {
                loop_kind: Some(true),
                bpm: None,
            },
            receiver,
            cancel: Arc::new(PreviewAtomicBool::new(false)),
            presentation: PreviewPresentation {
                loading_status: "resolving raw source for Ganjo ganjo".into(),
                playing_status: "playing raw preview for Ganjo ganjo".into(),
                failure_prefix: "Ganjo ganjo: raw preview lookup failed".into(),
                diagnostics: None,
            },
        });
        // The source appears after resolution but before the UI consumes it.
        fs::write(&sfz, "<region> sample=tone.wav key=60\n").unwrap();
        assert!(sfz.is_file());
        assert!(studio.poll_preview_fallback());
        assert!(
            studio.factory.previewer.track().is_none(),
            "missing mapping must stay terminal, not become raw audio"
        );
        assert!(
            studio
                .factory
                .previewer
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("source file is missing"),
            "{:?}",
            studio.factory.previewer.error
        );
        assert!(studio.status.contains("source file is missing"), "{}", studio.status);
        drop(studio);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_raw_source_uses_ready_generated_preview() {
        let root = q18_temp_dir("missing-source-generated");
        let (library, ganjo_dir, _kit_dir) = q18_library(&root);
        let generated = root.join("previews/ganjo-custom.wav");
        fs::create_dir_all(generated.parent().unwrap()).unwrap();
        q18_test_wav(&generated);
        let sfz = ganjo_dir.join("ganjo.sfz");
        fs::remove_file(&sfz).unwrap();

        let mut studio = Studio::with_sample_rate(48_000);
        studio.factory.library = Some(Arc::new(library));
        studio.factory.previews = Some(Arc::new(PreviewManifest {
            items: vec![PreviewItem {
                id: "ganjo:instrument:ganjo.sfz".into(),
                path: "previews/ganjo-custom.wav".into(),
                fingerprint: "0123456789abcdef".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        studio.factory.previewer.test_stream_ready = true;
        let (sender, receiver) = mpsc::channel();
        sender
            .send(RawFallbackResult::MissingSource(sfz))
            .unwrap();
        studio.factory.previewer.raw_fallback = Some(RawFallbackPending {
            id: "ganjo:instrument:ganjo.sfz".into(),
            name: "Ganjo ganjo".into(),
            hint: PreviewSoundHint {
                loop_kind: Some(true),
                bpm: None,
            },
            receiver,
            cancel: Arc::new(PreviewAtomicBool::new(false)),
            presentation: PreviewPresentation {
                loading_status: "resolving raw source for Ganjo ganjo".into(),
                playing_status: "playing raw preview for Ganjo ganjo".into(),
                failure_prefix: "Ganjo ganjo: raw preview lookup failed".into(),
                diagnostics: None,
            },
        });

        assert!(studio.poll_preview_fallback());
        let track = studio.factory.previewer.track().expect("generated preview");
        assert_eq!(track.id, "ganjo:instrument:ganjo.sfz");
        assert_eq!(track.path, generated);
        assert!(studio.factory.previewer.error.is_none());
        assert!(studio.status.contains("loading preview"), "{}", studio.status);
        drop(studio);
        let _ = fs::remove_dir_all(&root);
    }
    #[test]
    fn broken_generated_preview_diagnostic_survives_raw_mapping_error() {
        let root = q18_temp_dir("combined-diagnostics");
        let (library, ganjo_dir, _kit_dir) = q18_library(&root);
        fs::write(ganjo_dir.join("ganjo.sfz"), [0xff_u8, 0xfe, 0xfd]).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.factory.library = Some(Arc::new(library));
        studio.factory.previews = Some(Arc::new(PreviewManifest {
            items: vec![PreviewItem {
                id: "ganjo:instrument:ganjo.sfz".into(),
                path: "previews/missing-ganjo.ogg".into(),
                fingerprint: "0123456789abcdef".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        studio.preview_factory_row(FactoryRow::Instrument(0, 0));
        settle_raw_preview(&mut studio);
        assert!(studio.factory.previewer.track().is_none());
        let error = studio.factory.previewer.error.clone().unwrap_or_default();
        assert!(error.contains("preview file is missing"), "{error}");
        assert!(error.contains("cannot read instrument mapping"), "{error}");
        assert!(studio.status.contains("preview file missing"), "{}", studio.status);
        assert!(studio.status.contains("source mapping failed"), "{}", studio.status);
        drop(studio);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn broken_preview_path_and_missing_source_asset_are_reported_distinctly() {
        let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut studio = Studio::new(&creation, None);
        let root = q18_temp_dir("failure-paths");
        let raw = root.join("raw.wav");
        q18_test_wav(&raw);
        studio.factory.library = Some(Arc::new(ContentLibrary {
            root: root.clone(),
            packs: Vec::new(),
            errors: Vec::new(),
        }));
        studio.factory.previews = Some(Arc::new(PreviewManifest {
            items: vec![PreviewItem {
                id: "fixture:broken-preview".into(),
                path: "previews/missing-preview.ogg".into(),
                fingerprint: "0123456789abcdef".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        studio.start_factory_preview_with(
            "fixture:broken-preview",
            "Broken Preview",
            None,
            PreviewSoundHint::default(),
        );
        assert!(studio.factory.previewer.track().is_none());
        assert_eq!(studio.status, "preview file missing for Broken Preview");
        assert!(
            studio.factory.previewer.error.as_deref().unwrap_or_default().contains("preview file is missing"),
            "{:?}",
            studio.factory.previewer.error
        );
        studio.start_factory_preview_with(
            "fixture:missing-source",
            "Missing Source",
            Some(PathBuf::from("/definitely/not/installed/rusty-source.wav")),
            PreviewSoundHint::default(),
        );
        assert!(studio.factory.previewer.track().is_none());
        assert_eq!(studio.status, "Missing Source: source file is missing");
        assert!(
            studio.factory.previewer.error.as_deref().unwrap_or_default().contains("source file is missing"),
            "{:?}",
            studio.factory.previewer.error
        );
        studio.factory.preview_error = Some("Parse manifest.json: expected value".into());
        studio.start_factory_preview_with(
            "fixture:no-manifest",
            "Unreadable Manifest",
            None,
            PreviewSoundHint::default(),
        );
        assert_eq!(studio.status, "preview manifest unreadable for Unreadable Manifest");
        assert!(
            studio.factory.previewer.error.as_deref().unwrap_or_default().contains("unreadable"),
            "{:?}",
            studio.factory.previewer.error
        );
        studio.start_factory_preview_with(
            "fixture:manifest-and-missing-source",
            "Broken Source",
            Some(root.join("missing.wav")),
            PreviewSoundHint::default(),
        );
        assert!(studio.factory.previewer.track().is_none());
        assert!(
            studio.status.contains("preview manifest unreadable")
                && studio.status.contains("source file is missing"),
            "{}",
            studio.status
        );
        let error = studio.factory.previewer.error.clone().unwrap_or_default();
        assert!(
            error.contains("preview manifest is unreadable")
                && error.contains("source file is missing"),
            "{error}"
        );
        studio.start_factory_preview_with(
            "fixture:manifest-raw-play",
            "Raw Still Plays",
            Some(raw.clone()),
            PreviewSoundHint::default(),
        );
        let track = studio.factory.previewer.track().expect("raw fallback plays");
        assert_eq!(track.path, raw);
        assert!(studio.status.contains("preview manifest unreadable"), "{}", studio.status);
        assert!(
            studio.factory.previewer.error.as_deref().unwrap_or_default().contains("preview manifest is unreadable"),
            "{:?}",
            studio.factory.previewer.error
        );
        drop(studio);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn content_kits_fill_gm_pads_and_keep_chokes() {
        let kit = KitDef {
            name: "Test".into(),
            pads: vec![
                KitPadDef { note: 36, path: "k.wav".into(), role: "kick".into(), choke: None },
                KitPadDef { note: 42, path: "ch.wav".into(), role: "closed hat".into(), choke: Some(1) },
                KitPadDef { note: 70, path: "x.wav".into(), role: "perc".into(), choke: None },
            ],
            mapping: String::new(),
            preview_role: String::new(),
        };
        let rack = drum_rack_from_content_kit("pack", &kit);
        assert_eq!(rack.pads[0].sample, Some(SampleRef::Content { pack: "pack".into(), path: "k.wav".into() }));
        assert_eq!(rack.pads[6].choke, Some(1));
        assert!(rack.pads.iter().any(|p| p.sample == Some(SampleRef::Content { pack: "pack".into(), path: "x.wav".into() })),
            "a note outside the pads still gets a pad");
    }

    #[test]
    fn licence_filter_separates_families() {
        assert!(FactoryLicence::Cc0.accepts("CC0-1.0"));
        assert!(FactoryLicence::By.accepts("CC-BY-4.0"));
        assert!(!FactoryLicence::By.accepts("CC-BY-SA-3.0"));
        assert!(FactoryLicence::BySa.accepts("CC-BY-SA-3.0"));
    }

    #[test]
    fn search_over_twenty_thousand_sounds_is_fast() {
        let assets: Vec<AssetRecord> = (0..20_000)
            .map(|i| AssetRecord {
                id: format!("p:{i}"),
                path: format!("Drums/kick-{i}.wav"),
                name: format!("Kick {i}"),
                kind: if i % 3 == 0 { "loop".into() } else { "one-shot".into() },
                family: "Drums".into(),
                tags: vec!["kick".into(), "punchy".into()],
                ..Default::default()
            })
            .collect();
        let library = ContentLibrary {
            root: PathBuf::from("/c"),
            packs: vec![InstalledPack {
                dir: PathBuf::from("/c/p"),
                manifest: daw_core::content::PackManifest { id: "p".into(), name: "P".into(), ..Default::default() },
                assets,
            }],
            errors: Vec::new(),
        };
        let mut ui = FactoryUi { library: Some(Arc::new(library)), ..FactoryUi { kind: FactoryKind::All, ..FactoryUi::default() } };
        let started = std::time::Instant::now();
        ui.refresh_rows("kick 19");
        let elapsed = started.elapsed();
        let expected = (0..20_000).filter(|i| i.to_string().contains("19")).count();
        assert_eq!(ui.rows.len(), expected);
        ui.kind = FactoryKind::Loops;
        ui.refresh_rows("");
        assert_eq!(ui.rows.len(), 6_667);
        assert!(elapsed < Duration::from_millis(250), "search took {elapsed:?}");
    }

    #[test]
    fn project_credits_name_each_pack_and_sharealike() {
        let mut project = Project::new("t", Tempo::from_bpm(120.0).unwrap());
        let mut track = Track::new(1, "Kit", TrackKind::Midi);
        let mut rack = DrumRackState::default();
        rack.pads[0].sample = Some(SampleRef::Content { pack: "sa".into(), path: "k.wav".into() });
        track.instrument = Some(BuiltinInstrument::drum_rack(rack));
        project.tracks.push(track);
        let library = ContentLibrary {
            root: PathBuf::from("/c"),
            packs: vec![InstalledPack {
                dir: PathBuf::from("/c/sa"),
                manifest: daw_core::content::PackManifest {
                    id: "sa".into(),
                    name: "Share Kit".into(),
                    attribution: "Share Kit by Someone, CC BY-SA 3.0.".into(),
                    license: daw_core::content::PackLicense { id: "CC-BY-SA-3.0".into(), sharealike: true, attribution_required: true, url: String::new() },
                    ..Default::default()
                },
                assets: Vec::new(),
            }],
            errors: Vec::new(),
        };
        let text = project_credits(&project, &library);
        assert!(text.contains("Share Kit by Someone"), "{text}");
        assert!(text.contains("ShareAlike"), "{text}");
    }

    // ---------------------------------------------------------- 400-B load budget

    fn wav_bytes(frames: usize) -> Vec<u8> {
        let data = (frames * 2) as u32;
        let mut out = Vec::new();
        out.extend(b"RIFF");
        out.extend((36 + data).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(44_100u32.to_le_bytes());
        out.extend(88_200u32.to_le_bytes());
        out.extend(2u16.to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend(data.to_le_bytes());
        out.extend((0..frames).flat_map(|i| (((i % 50) as i16 - 25) * 300).to_le_bytes()));
        out
    }

    /// A one-sample instrument whose decoded size is exactly 1000 bytes.
    fn fixture_instrument(dir: &Path, name: &str) -> SampleRef {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(format!("{name}.wav")), wav_bytes(500)).unwrap();
        let sfz = dir.join(format!("{name}.sfz"));
        std::fs::write(&sfz, format!("<region> sample={name}.wav key=60\n")).unwrap();
        SampleRef::File { path: sfz }
    }

    fn fixture_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rusty-400b-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn settle_all(cache: &mut MultiSampleCache) {
        while cache.slots.values().any(|s| matches!(s, MultiSlot::Queued | MultiSlot::Loading(..))) {
            cache.wait_loading();
        }
    }

    #[test]
    fn over_budget_load_fails_before_decoding_and_holds_no_memory() {
        let dir = fixture_dir("over");
        let big = fixture_instrument(&dir, "big");
        let mut cache = MultiSampleCache::with_budget(LoadBudget::new(500));
        assert!(cache.get(&big, true).is_none());
        let MultiStatus::Failed(error) = cache.status(&big) else { panic!("expected failure") };
        assert!(error.contains("nothing was loaded"), "{error}");
        assert_eq!(cache.budget_use().0, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn aggregate_over_budget_refuses_the_second_and_keeps_the_first_playing() {
        let dir = fixture_dir("aggregate");
        let (a, b) = (fixture_instrument(&dir, "a"), fixture_instrument(&dir, "b"));
        let mut cache = MultiSampleCache::with_budget(LoadBudget::new(1500));
        assert!(cache.get(&a, true).is_some());
        assert_eq!(cache.budget_use().0, 1000, "the estimate is replaced by the measured size");
        assert!(cache.get(&b, true).is_none());
        assert!(matches!(cache.status(&b), MultiStatus::Failed(_)));
        assert!(matches!(cache.status(&a), MultiStatus::Ready(_)), "an active set is never evicted");
        assert_eq!(cache.budget_use().0, 1000);
        // Freeing the first makes room for the second.
        cache.retain(&[]);
        assert_eq!(cache.budget_use().0, 0);
        assert!(cache.get(&b, true).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loads_run_one_at_a_time_in_request_order() {
        let dir = fixture_dir("serial");
        let (a, b) = (fixture_instrument(&dir, "a"), fixture_instrument(&dir, "b"));
        let mut cache = MultiSampleCache::with_budget(LoadBudget::new(1 << 20));
        cache.request(&a);
        cache.request(&b);
        let loading = cache.slots.values().filter(|s| matches!(s, MultiSlot::Loading(..))).count();
        assert_eq!(loading, 1);
        assert!(matches!(cache.slots.get(&b), Some(MultiSlot::Queued)));
        settle_all(&mut cache);
        assert!(matches!(cache.status(&a), MultiStatus::Ready(_)));
        assert!(matches!(cache.status(&b), MultiStatus::Ready(_)));
        assert_eq!(cache.budget_use().0, 2000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_choice_that_is_dropped_never_lands_and_frees_its_reservation() {
        let dir = fixture_dir("stale");
        let (a, b) = (fixture_instrument(&dir, "a"), fixture_instrument(&dir, "b"));
        let mut cache = MultiSampleCache::with_budget(LoadBudget::new(1 << 20));
        cache.request(&a);
        cache.request(&b);
        cache.retain(std::slice::from_ref(&b)); // the track moved on from a while it decodes
        settle_all(&mut cache);
        assert!(!cache.slots.contains_key(&a), "the stale result is discarded");
        assert!(matches!(cache.status(&b), MultiStatus::Ready(_)));
        assert_eq!(cache.budget_use().0, 1000);
        let c = fixture_instrument(&dir, "c");
        let d = fixture_instrument(&dir, "d");
        cache.request(&c); // starts decoding at once
        cache.request(&d); // waits behind it
        cache.retain(std::slice::from_ref(&b));
        assert!(!cache.slots.contains_key(&d), "a queued request that is dropped never starts");
        settle_all(&mut cache);
        assert!(!cache.slots.contains_key(&c), "the running one is discarded on arrival");
        assert_eq!(cache.budget_use().0, 1000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_load_releases_its_reservation() {
        let missing = SampleRef::File { path: PathBuf::from("/nonexistent/rusty-400b/none.sfz") };
        let mut cache = MultiSampleCache::with_budget(LoadBudget::new(1 << 20));
        assert!(cache.get(&missing, true).is_none());
        assert!(matches!(cache.status(&missing), MultiStatus::Failed(_)));
        assert_eq!(cache.budget_use().0, 0);
    }

    fn library_with(instruments: Vec<(&str, &str, &str)>) -> ContentLibrary {
        let mut by_pack: Vec<(String, Vec<InstrumentDef>)> = Vec::new();
        for (pack, name, sfz) in instruments {
            let def = InstrumentDef { name: name.into(), sfz: sfz.into(), family: "Piano".into(), preview_role: String::new() };
            match by_pack.iter_mut().find(|(id, _)| id == pack) {
                Some((_, list)) => list.push(def),
                None => by_pack.push((pack.into(), vec![def])),
            }
        }
        ContentLibrary {
            root: PathBuf::from("/c"),
            packs: by_pack.into_iter().map(|(id, instruments)| InstalledPack {
                dir: PathBuf::from(format!("/c/{id}")),
                manifest: daw_core::content::PackManifest { id: id.clone(), name: id, instruments, ..Default::default() },
                assets: Vec::new(),
            }).collect(),
            errors: Vec::new(),
        }
    }

    #[test]
    fn real_mode_lists_only_accepted_catalogued_patches_and_filters_by_family() {
        let rejected = RecordedCatalogue::embedded().patches().iter().find(|p| !p.accepted).expect("a rejected patch");
        let library = library_with(vec![
            ("ganjo", "ganjo", "ganjo.sfz"),
            ("ganjo", "not catalogued", "other.sfz"),
            (rejected.pack_id.as_str(), "rejected", rejected.sfz_path.as_str()),
        ]);
        let mut ui = FactoryUi { library: Some(Arc::new(library)), ..FactoryUi::default() };
        assert_eq!(ui.kind, FactoryKind::Real, "the flagship browser opens on REAL");
        ui.refresh_rows("");
        assert_eq!(ui.rows.len(), 1, "{:?}", ui.rows);
        ui.family = Some("guitars".into());
        ui.refresh_rows("");
        assert_eq!(ui.rows.len(), 1);
        ui.family = Some("brass".into());
        ui.refresh_rows("");
        assert!(ui.rows.is_empty());
        ui.family = None;
        ui.kind = FactoryKind::All;
        ui.refresh_rows("");
        assert!(ui.rows.len() > 1, "ALL still shows what the catalogue does not list");
    }

    #[test]
    fn loading_a_real_patch_is_one_undoable_assignment() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
        let before = studio.project.clone();
        studio.load_factory_instrument(Some(1), "ganjo", "ganjo.sfz", "Ganjo");
        let after = studio.project.clone();
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
        studio.history_step(false);
        assert_eq!(studio.project, before, "one undo restores the previous instrument");
        studio.history_step(true);
        assert_eq!(studio.project, after, "redo brings the patch back");
        let loaded = studio.project.track_mut(1).and_then(|t| t.instrument.clone()).and_then(|i| i.multisampler);
        let state = loaded.expect("a MULTI-SAMPLER was assigned");
        assert_eq!(state.sfz, Some(SampleRef::Content { pack: "ganjo".into(), path: "ganjo.sfz".into() }));
        assert_eq!(state.name, "Ganjo");
    }

    #[test]
    fn a_missing_pack_names_the_pack_size_and_install_command() {
        let notice = missing_pack_notice("ganjo", "ganjo.sfz");
        assert!(notice.contains("\"ganjo\" is not installed"), "{notice}");
        assert!(notice.contains("MB of audio"), "{notice}");
        assert!(notice.contains("rusty_content.py build ganjo"), "{notice}");
        assert!(!missing_pack_notice("unknown-pack", "x.sfz").contains("MB of audio"));
    }

    // ---------------------------------------------------------- 460 cue preview

    const PREVIEW_RATE: u32 = 48_000;

    fn preview_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-preview-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Decaying sine bursts on every beat at `bpm`, so both onset spacing and
    /// pitch can be measured from the stretched preview.
    fn beat_bursts(rate: u32, bpm: f64, beats: usize, burst_hz: f32, burst_frames: usize) -> Arc<[StereoFrame]> {
        let beat_frames = (rate as f64 * 60.0 / bpm).round() as usize;
        let mut frames = vec![StereoFrame::ZERO; beat_frames * beats];
        for beat in 0..beats {
            let start = beat * beat_frames;
            for offset in 0..burst_frames.min(beat_frames) {
                let env = (1.0 - offset as f32 / burst_frames as f32).max(0.0);
                let sample = (std::f32::consts::TAU * burst_hz * offset as f32 / rate as f32).sin()
                    * 0.8
                    * env;
                frames[start + offset] = StereoFrame { left: sample, right: sample };
            }
        }
        frames.into()
    }

    fn burst_onsets(frames: &[StereoFrame], threshold: f32, min_gap: usize) -> Vec<usize> {
        let mut onsets = Vec::new();
        let mut last: Option<usize> = None;
        let mut index = 0;
        while index < frames.len() {
            if frames[index].left.abs() > threshold
                && last.is_none_or(|previous| index >= previous + min_gap)
            {
                onsets.push(index);
                last = Some(index);
                index += min_gap;
            } else {
                index += 1;
            }
        }
        onsets
    }

    #[test]
    fn tempo_match_scales_a_loop_to_the_playing_project_and_keeps_pitch() {
        let source = beat_bursts(PREVIEW_RATE, 90.0, 8, 1_000.0, 1_500);
        let request = TempoMatchRequest {
            project_bpm: 120.0,
            source_bpm: Some(90.0),
            loop_kind: Some(true),
        };
        let (matched, tempo, info) = prepare_preview_frames(source.clone(), PREVIEW_RATE, Some(&request));
        let info = info.expect("the loop matched the project tempo");
        assert_eq!(info.source_bpm, 90.0);
        assert_eq!(info.target_bpm, 120.0);
        assert!((info.speed - 4.0 / 3.0).abs() < 1.0e-6);
        assert!(tempo.is_some(), "tempo is measured for the player label");
        let expected = (source.len() as f64 / info.speed).round() as usize;
        assert!(
            matched.len().abs_diff(expected) <= 64,
            "stretched length {} vs expected {expected}",
            matched.len()
        );
        // 90 -> 120 BPM shortens every beat from 0.667 s to 0.5 s (24,000 frames).
        let onsets = burst_onsets(&matched, 0.08, 12_000);
        assert!(onsets.len() >= 6, "detected onsets: {onsets:?}");
        let span = (onsets[onsets.len() - 1] - onsets[0]) as f64;
        let mean_gap = span / (onsets.len() - 1) as f64;
        assert!(
            (mean_gap - 24_000.0).abs() <= 128.0,
            "mean beat gap {mean_gap:.1} frames, onsets {onsets:?}"
        );
        for pair in onsets.windows(2) {
            let gap = pair[1] - pair[0];
            assert!((gap as i64 - 24_000).abs() <= 512, "beat gap {gap} frames");
        }
        // The 1 kHz burst stays at 1 kHz; plain resampling to 1.333x would
        // move it to about 1.33 kHz. Measure zero crossings inside one burst.
        let second = onsets[1];
        let window = &matched[second + 200..second + 800];
        let crossings = window.windows(2).filter(|pair| {
            (pair[0].left >= 0.0) != (pair[1].left >= 0.0)
        }).count();
        let seconds = (window.len() - 1) as f32 / PREVIEW_RATE as f32;
        let hz = crossings as f32 / (2.0 * seconds);
        assert!((850.0..=1_150.0).contains(&hz), "stretched burst pitch {hz:.0} Hz");

        // One-shots and already-matching tempos stay raw; unknown/out-of-range
        // ratios are left plain rather than failing the audition.
        let one_shot = TempoMatchRequest { loop_kind: Some(false), ..request.clone() };
        let (plain, _, info) = prepare_preview_frames(source.clone(), PREVIEW_RATE, Some(&one_shot));
        assert!(info.is_none());
        assert_eq!(plain.len(), source.len());
        let same = TempoMatchRequest { project_bpm: 90.0, ..request.clone() };
        let (plain, _, info) = prepare_preview_frames(source.clone(), PREVIEW_RATE, Some(&same));
        assert!(info.is_none());
        assert_eq!(plain.len(), source.len());
        let extreme = TempoMatchRequest { project_bpm: 400.0, ..request };
        let (plain, _, info) = prepare_preview_frames(source.clone(), PREVIEW_RATE, Some(&extreme));
        assert!(info.is_none());
        assert_eq!(plain.len(), source.len());
        // Stopped transport sends no request at all.
        assert_eq!(preview_tempo_request(false, 120.0, PreviewSoundHint::default()), None);
        assert_eq!(
            preview_tempo_request(true, 120.0, PreviewSoundHint { loop_kind: Some(true), bpm: Some(90.0) }),
            Some(TempoMatchRequest { project_bpm: 120.0, source_bpm: Some(90.0), loop_kind: Some(true) })
        );
    }

    fn write_preview_wav(path: &Path, rate: u32, frames: usize, hz: f32) {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for index in 0..frames {
            let sample = (std::f32::consts::TAU * hz * index as f32 / rate as f32).sin() * 0.4;
            writer.write_sample(sample).unwrap();
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
    }

    #[test]
    fn preview_tempo_follows_the_playhead_across_a_tempo_change() {
        let mut studio = Studio::with_sample_rate(PREVIEW_RATE);
        let mut map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let change_tick = 4 * PPQ;
        map.insert(MusicalTime::from_ticks(change_tick), Tempo::from_bpm(90.0).unwrap())
            .unwrap();
        studio.project.tempo_map = map;
        studio.playing = true;
        studio.playhead_frame = 0;
        assert!((studio.preview_project_bpm() - 120.0).abs() < 1.0e-9);
        let change_frame = studio
            .project
            .tempo_map
            .sample_frame_at(MusicalTime::from_ticks(change_tick), PREVIEW_RATE)
            .unwrap();
        studio.playhead_frame = change_frame + PREVIEW_RATE as u64;
        let bpm = studio.preview_project_bpm();
        assert!(
            (bpm - 90.0).abs() < 1.0e-6,
            "the preview must follow the playhead tempo after the change, got {bpm}"
        );
        let request = studio
            .preview_tempo_request_for(PreviewSoundHint { loop_kind: Some(true), bpm: Some(90.0) })
            .expect("playing sends a tempo request");
        assert!((request.project_bpm - 90.0).abs() < 1.0e-6, "{request:?}");
    }

    #[test]
    fn replay_recomputes_the_tempo_match_at_the_current_playhead() {
        let mut studio = Studio::with_sample_rate(PREVIEW_RATE);
        let mut map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let change_tick = 4 * PPQ;
        map.insert(MusicalTime::from_ticks(change_tick), Tempo::from_bpm(90.0).unwrap())
            .unwrap();
        studio.project.tempo_map = map;
        studio.playing = true;
        studio.factory.previewer.track = Some(PreviewTrack {
            id: "p:loop".into(),
            name: "Loop".into(),
            path: PathBuf::from("loop.wav"),
            source_pack_root: None,
            presentation: None,
            hint: PreviewSoundHint { loop_kind: Some(true), bpm: None },
        });
        studio.playhead_frame = 0;
        let first = studio.replay_preview_request().expect("playing sends a request");
        assert!((first.project_bpm - 120.0).abs() < 1.0e-6);
        let change_frame = studio
            .project
            .tempo_map
            .sample_frame_at(MusicalTime::from_ticks(change_tick), PREVIEW_RATE)
            .unwrap();
        studio.playhead_frame = change_frame + PREVIEW_RATE as u64;
        let replay = studio.replay_preview_request().expect("playing sends a request");
        assert!(
            (replay.project_bpm - 90.0).abs() < 1.0e-6,
            "replay must follow the current playhead tempo, got {replay:?}"
        );
        assert_eq!(replay.source_bpm, None);
        assert_eq!(replay.loop_kind, Some(true));
    }

    fn write_sparse_long_wav(dir: &Path, name: &str, rate: u32, minutes: usize) -> PathBuf {
        use std::io::Write as _;
        let path = dir.join(name);
        let input_frames = minutes * 60 * rate as usize;
        let data_len = (input_frames * 2) as u32;
        let mut header = Vec::new();
        header.extend(b"RIFF");
        header.extend((36 + data_len).to_le_bytes());
        header.extend(b"WAVEfmt ");
        header.extend(16u32.to_le_bytes());
        header.extend(1u16.to_le_bytes());
        header.extend(1u16.to_le_bytes());
        header.extend(rate.to_le_bytes());
        header.extend((rate * 2).to_le_bytes());
        header.extend(2u16.to_le_bytes());
        header.extend(16u16.to_le_bytes());
        header.extend(b"data");
        header.extend(data_len.to_le_bytes());
        let mut file = fs::File::create(&path).unwrap();
        file.write_all(&header).unwrap();
        file.set_len(header.len() as u64 + u64::from(data_len)).unwrap();
        path
    }

    fn preview_job_for_test(
        path: &Path,
        cancel: Arc<PreviewAtomicBool>,
    ) -> (PreviewJob, mpsc::Receiver<Result<PreviewDecoded, String>>) {
        let (sender, receiver) = mpsc::channel();
        (
            PreviewJob {
                path: path.to_owned(),
                source_pack_root: None,
                rate: PREVIEW_RATE,
                tempo_match: None,
                cancel,
                result: sender,
            },
            receiver,
        )
    }

    #[test]
    fn long_preview_decodes_a_bounded_prefix_before_any_analysis() {
        let dir = preview_dir("long-prefix");
        let wav = write_sparse_long_wav(&dir, "thirty-minutes.wav", 8_000, 30);
        let input_frames = 30 * 60 * 8_000;
        let started = std::time::Instant::now();
        let decoded = decode_preview(&wav, PREVIEW_RATE, None).unwrap();
        let elapsed = started.elapsed();
        println!(
            "460 long preview: {input_frames} input frames decoded to {} preview frames in {elapsed:?}",
            decoded.frames.len()
        );
        assert_eq!(
            decoded.frames.len(),
            PREVIEW_RATE as usize * MAX_PREVIEW_SECONDS,
            "the preview keeps the bounded sixty-second prefix"
        );
        assert!(
            elapsed < Duration::from_millis(8_000),
            "a long source must not be fully decoded before trimming: {elapsed:?} (pre-repair took about 18 s for ten minutes)"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cancelled_long_preview_stops_promptly_and_never_delivers_a_result() {
        let dir = preview_dir("cancel-long");
        let wav = write_sparse_long_wav(&dir, "thirty-minutes.wav", 8_000, 30);
        let cancel = Arc::new(PreviewAtomicBool::new(false));
        let (job, receiver) = preview_job_for_test(&wav, Arc::clone(&cancel));
        let (worker, stats) = PreviewWorker::spawn_with(execute_preview_job).unwrap();
        worker.queue.submit(job);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while stats.started.load(Ordering::Acquire) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(stats.started.load(Ordering::Acquire), 1, "the long decode started");
        let cancelled_at = std::time::Instant::now();
        worker.queue.cancel_current();
        let deadline = cancelled_at + Duration::from_secs(3);
        while stats.cancelled.load(Ordering::Acquire) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        let stop_latency = cancelled_at.elapsed();
        println!("460 cancellation latency: {stop_latency:?} for a 30-minute source");
        assert_eq!(stats.cancelled.load(Ordering::Acquire), 1, "cancelled job observed");
        assert_eq!(stats.finished.load(Ordering::Acquire), 0, "cancelled job is not a finished result");
        assert!(
            stop_latency < Duration::from_millis(1_500),
            "cancellation latency {stop_latency:?}"
        );
        assert!(
            receiver.try_recv().is_err(),
            "a cancelled preview never delivers audio to the UI"
        );
        drop(worker);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_pre_cancelled_preview_job_does_no_decode_or_analysis() {
        let cancel = PreviewAtomicBool::new(true);
        let started = std::time::Instant::now();
        let result = decode_preview_job(
            Path::new("/nonexistent/rusty-460-pre-cancelled.wav"),
            PREVIEW_RATE,
            None,
            &cancel,
        );
        assert!(matches!(result, Err(PreviewFailure::Cancelled)));
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn tempo_warp_checks_cancellation_while_rendering() {
        // 30 seconds of 1 kHz beat bursts: long enough for a real offline warp.
        let source = beat_bursts(PREVIEW_RATE, 90.0, 45, 1_000.0, 1_500);
        let cancel = Arc::new(PreviewAtomicBool::new(false));
        let canceller = Arc::clone(&cancel);
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(5));
            canceller.store(true, Ordering::Release);
        });
        let started = std::time::Instant::now();
        let result = tempo_match_frames_cancellable(source, PREVIEW_RATE, 4.0 / 3.0, &cancel);
        let elapsed = started.elapsed();
        handle.join().unwrap();
        println!("460 warp cancellation latency: {elapsed:?}");
        assert!(
            matches!(result, Err(PreviewFailure::Cancelled)),
            "cancellation must stop the offline warp and discard its output"
        );
        assert!(elapsed < Duration::from_secs(2), "warp cancellation latency {elapsed:?}");
    }

    #[test]
    fn rapid_preview_requests_coalesce_to_one_pending_job_and_cancel_the_rest() {
        let queue = PreviewQueue::new();
        let mut receivers = Vec::new();
        let mut tokens = Vec::new();
        for index in 0..=50 {
            let token = Arc::new(PreviewAtomicBool::new(false));
            let (job, receiver) =
                preview_job_for_test(Path::new(&format!("rapid-{index}.wav")), Arc::clone(&token));
            queue.submit(job);
            receivers.push(receiver);
            tokens.push(token);
        }
        {
            let state = queue.state.lock().unwrap();
            assert_eq!(state.pending.as_ref().map(|job| job.path.clone()), Some(PathBuf::from("rapid-50.wav")));
        }
        for index in 0..50 {
            assert!(tokens[index].load(Ordering::Acquire), "superseded request {index} cancelled");
            assert!(
                matches!(receivers[index].try_recv(), Err(TryRecvError::Disconnected)),
                "superseded request {index} sender dropped"
            );
        }
        assert!(!tokens[50].load(Ordering::Acquire), "newest request stays live");
        let job = queue.next_job().expect("newest job runs");
        assert_eq!(job.path, PathBuf::from("rapid-50.wav"));
        queue.cancel_current();
        assert!(tokens[50].load(Ordering::Acquire), "stop cancels the running job");
        queue.shutdown();
        assert!(queue.next_job().is_none());
    }

    #[test]
    fn preview_worker_runs_one_job_at_a_time_and_cancels_superseded_work() {
        let (entered, entered_rx) = mpsc::channel::<PathBuf>();
        let (worker, stats) = PreviewWorker::spawn_with(move |job| {
            entered.send(job.path.clone()).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !preview_cancelled(&job.cancel) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
        })
        .unwrap();
        let first_cancel = Arc::new(PreviewAtomicBool::new(false));
        let (first, _first_rx) = preview_job_for_test(Path::new("first.wav"), Arc::clone(&first_cancel));
        worker.queue.submit(first);
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), PathBuf::from("first.wav"));
        let second_cancel = Arc::new(PreviewAtomicBool::new(false));
        let (second, _second_rx) =
            preview_job_for_test(Path::new("second.wav"), Arc::clone(&second_cancel));
        worker.queue.submit(second);
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), PathBuf::from("second.wav"));
        assert_eq!(stats.started.load(Ordering::Acquire), 2, "both requests ran, in order");
        assert_eq!(stats.active.load(Ordering::Acquire), 1, "only the newer request is active");
        assert_eq!(stats.max_active.load(Ordering::Acquire), 1, "never more than one job active");
        assert!(first_cancel.load(Ordering::Acquire), "running request cancelled");
        assert!(!second_cancel.load(Ordering::Acquire), "new request stays live");
        worker.queue.cancel_current();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while stats.active.load(Ordering::Acquire) != 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(stats.active.load(Ordering::Acquire), 0);
        assert_eq!(stats.cancelled.load(Ordering::Acquire), 2, "both superseded jobs observed cancellation");
        println!(
            "460 rapid supersession: started {} max_active {} cancelled {}",
            stats.started.load(Ordering::Acquire),
            stats.max_active.load(Ordering::Acquire),
            stats.cancelled.load(Ordering::Acquire)
        );
        drop(worker);
    }

    #[test]
    fn previewer_teardown_does_not_wait_for_a_blocked_file_read() {
        let (read_started_tx, read_started_rx) = mpsc::channel::<()>();
        let (release_read_tx, release_read_rx) = mpsc::channel::<()>();
        // Inject a read that blocks inside the real job pipeline until this
        // test releases it, like File::open/read on a stalled removable or
        // network library mount.
        let (worker, stats) = PreviewWorker::spawn_with(move |job| {
            execute_preview_job_with(job, |_path, _rate, _tempo_match, _cancel| {
                let _ = read_started_tx.send(());
                let _ = release_read_rx.recv();
                Err(PreviewFailure::Message("blocked read returned".into()))
            });
        })
        .unwrap();
        let (current_job, current_rx) = preview_job_for_test(
            Path::new("stalled-removable.wav"),
            Arc::new(PreviewAtomicBool::new(false)),
        );
        let current_cancel = Arc::clone(&current_job.cancel);
        let (pending_job, pending_rx) = preview_job_for_test(
            Path::new("queued-after-stall.wav"),
            Arc::new(PreviewAtomicBool::new(false)),
        );
        let pending_cancel = Arc::clone(&pending_job.cancel);
        worker.queue.submit(current_job);
        read_started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the injected blocked read entered");
        worker.queue.submit(pending_job);

        let mut previewer = SamplePreviewer::default();
        previewer.loading = Some((PathBuf::from("stalled-removable.wav"), current_rx));
        previewer.current_cancel = Some(Arc::clone(&current_cancel));
        previewer.worker = Some(worker);

        let (teardown_tx, teardown_rx) = mpsc::channel::<Duration>();
        let teardown = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            drop(previewer);
            let _ = teardown_tx.send(started.elapsed());
        });
        let elapsed = match teardown_rx.recv_timeout(Duration::from_millis(1_000)) {
            Ok(elapsed) => elapsed,
            Err(_) => {
                // Release the stalled read so a joining implementation fails
                // cleanly instead of hanging the test or leaking its thread.
                let _ = release_read_tx.send(());
                let _ = teardown.join();
                panic!("SamplePreviewer teardown waited for the blocked file read");
            }
        };
        teardown.join().unwrap();
        println!("460 blocked-read teardown latency: {elapsed:?}");
        assert!(
            elapsed < Duration::from_millis(250),
            "UI teardown must not wait for blocked I/O: {elapsed:?}"
        );
        assert!(current_cancel.load(Ordering::Acquire), "running read cancelled");
        assert!(pending_cancel.load(Ordering::Acquire), "queued preview cancelled");
        assert_eq!(stats.started.load(Ordering::Acquire), 1);
        assert_eq!(stats.active.load(Ordering::Acquire), 1, "worker is still blocked in the read");
        assert_eq!(stats.exited.load(Ordering::Acquire), 0, "teardown must not join the blocked worker");
        assert!(
            matches!(pending_rx.try_recv(), Err(TryRecvError::Disconnected)),
            "the queued preview's sender is dropped on shutdown"
        );

        // Let the stalled syscall return: the single detached worker must
        // observe shutdown/cancellation, exit once, and never start the
        // queued job.
        release_read_tx.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while stats.exited.load(Ordering::Acquire) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(stats.exited.load(Ordering::Acquire), 1, "worker exits after the blocked read returns");
        assert_eq!(stats.started.load(Ordering::Acquire), 1, "queued job never starts after teardown");
        assert_eq!(stats.finished.load(Ordering::Acquire), 0, "no finished result after teardown");
        assert_eq!(stats.cancelled.load(Ordering::Acquire), 1, "blocked job observed cancellation");
        assert!(matches!(pending_rx.try_recv(), Err(TryRecvError::Disconnected)));
    }

    #[test]
    fn repeated_previewer_teardown_exits_each_worker_without_accumulating_threads() {
        for index in 0..16 {
            let (worker, stats) = PreviewWorker::spawn_with(execute_preview_job).unwrap();
            let (job, _receiver) = preview_job_for_test(
                Path::new(&format!("missing-teardown-{index}.wav")),
                Arc::new(PreviewAtomicBool::new(false)),
            );
            worker.queue.submit(job);
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while stats.finished.load(Ordering::Acquire) == 0
                && stats.cancelled.load(Ordering::Acquire) == 0
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(1));
            }
            let mut previewer = SamplePreviewer::default();
            previewer.worker = Some(worker);
            let started = std::time::Instant::now();
            drop(previewer);
            assert!(
                started.elapsed() < Duration::from_millis(100),
                "teardown {index} stalled: {:?}",
                started.elapsed()
            );
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while stats.exited.load(Ordering::Acquire) == 0 && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(stats.exited.load(Ordering::Acquire), 1, "worker {index} exited");
        }
    }

    #[test]
    fn preview_callback_never_blocks_when_the_playback_lock_is_held() {
        let previewer = SamplePreviewer::default();
        let guard = previewer.shared.playback.lock().unwrap();
        let started = std::time::Instant::now();
        let mut output = [1.0_f32; 8];
        previewer.shared.render(&mut output, 2);
        assert_eq!(output, [0.0; 8], "a contended callback renders silence");
        assert!(started.elapsed() < Duration::from_millis(50), "the callback must not wait");
        drop(guard);
    }

    #[test]
    fn decoding_a_loop_measures_tempo_and_computes_waveform_peaks_off_thread() {
        let dir = preview_dir("decode");
        let wav = dir.join("loop90.wav");
        // 8 beats at 90 BPM = 5.333 s.
        write_preview_wav(&wav, PREVIEW_RATE, 256_000, 440.0);
        let request = TempoMatchRequest {
            project_bpm: 120.0,
            source_bpm: Some(90.0),
            loop_kind: Some(true),
        };
        let decoded = decode_preview(&wav, PREVIEW_RATE, Some(&request)).unwrap();
        assert!(!decoded.frames.is_empty());
        assert!(decoded.frames.len() < 256_000, "tempo match shortened the loop");
        assert!(decoded.matched.is_some());
        assert!(!decoded.peaks.is_empty() && decoded.peaks.len() <= 384);
        let loudest = decoded.peaks.iter().copied().fold(0.0_f32, f32::max);
        assert!(loudest > 0.1, "waveform peaks reflect the real audio: {loudest}");
        assert!(decoded.tempo.is_some());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cue_level_scales_only_the_dedicated_preview_output() {
        let shared = PreviewShared::default();
        shared.volume_bits.store(0.7_f32.to_bits(), Ordering::Relaxed);
        let frames: Arc<[StereoFrame]> = Arc::from([
            StereoFrame { left: 1.0, right: -2.0 },
            StereoFrame { left: 0.5, right: 0.25 },
        ]);
        *shared.playback.lock().unwrap() = PreviewPlayback {
            frames: Some(frames),
            position: 0,
            playing: true,
        };
        let mut block = [0.0_f32; 8];
        shared.render(&mut block, 2);
        assert_eq!(&block[..4], &[0.7, -1.4, 0.35, 0.175]);
        shared.volume_bits.store(0.25_f32.to_bits(), Ordering::Relaxed);
        shared.stop();
        *shared.playback.lock().unwrap() = PreviewPlayback {
            frames: Some(Arc::from([StereoFrame { left: 1.0, right: 1.0 }])),
            position: 0,
            playing: true,
        };
        let mut block = [0.0_f32; 2];
        shared.render(&mut block, 2);
        assert_eq!(block, [0.25, 0.25], "cue level is the only gain on the cue path");
    }

    #[test]
    fn cue_audio_never_reaches_an_exported_stem() {
        let dir = preview_dir("cue-stem");
        let evidence = std::env::var_os("RUSTY_460_EVIDENCE").map(PathBuf::from);
        let out_dir = evidence.unwrap_or_else(|| dir.clone());
        fs::create_dir_all(&out_dir).unwrap();
        let loop_wav = dir.join("stem-source.wav");
        write_preview_wav(&loop_wav, PREVIEW_RATE, PREVIEW_RATE as usize, 220.0);
        let mut studio = Studio::with_sample_rate(PREVIEW_RATE);
        studio.view = View::Arrangement;
        studio.project = Project::new("cue-proof", Tempo::from_bpm(120.0).unwrap());
        studio.decode_cached(&loop_wav).unwrap();
        let mut track = Track::new(91, "TONE", TrackKind::Audio);
        let ticks = PPQ * 2;
        track.clips.push(Clip {
            id: 700,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(ticks),
            kind: ClipKind::Audio(AudioClip::new(loop_wav.clone())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks.push(track);
        studio.next_id = 1_000;
        let frames = studio.tick_to_frame(ticks);
        assert!(frames > 0);
        let before_project = studio.project.clone();

        let base_path = out_dir.join("stem-before-cue.wav");
        let schedule = studio.compiled_arrangement_schedule();
        let graph = studio.compiled_graph_with_live(false).unwrap();
        let peak = render_mix_to_wav(graph, &schedule, frames, &base_path, PREVIEW_RATE).unwrap();
        assert!(peak > 0.01, "the synthetic stem has real signal: {peak}");
        let bytes_before = fs::read(&base_path).unwrap();

        // A loud 1 kHz cue voice in the separate preview stream, playing at
        // 70% while the stem renders again.
        let cue_frames: Arc<[StereoFrame]> = (0..PREVIEW_RATE as usize)
            .map(|index| {
                let sample = (std::f32::consts::TAU * 1_000.0 * index as f32 / PREVIEW_RATE as f32).sin() * 0.5;
                StereoFrame { left: sample, right: sample }
            })
            .collect::<Vec<_>>()
            .into();
        studio.factory.volume = 0.7;
        studio.factory.previewer.set_volume(0.7);
        studio.factory.previewer.track = Some(PreviewTrack {
            id: "cue:proof".into(),
            name: "cue proof tone".into(),
            path: loop_wav.clone(),
            source_pack_root: None,
            presentation: None,
            hint: PreviewSoundHint::default(),
        });
        studio.factory.previewer.peaks = Some((
            loop_wav.clone(),
            native_sample_peaks(&cue_frames),
            cue_frames.len(),
        ));
        *studio.factory.previewer.shared.playback.lock().unwrap() = PreviewPlayback {
            frames: Some(Arc::clone(&cue_frames)),
            position: 0,
            playing: true,
        };
        assert!(studio.factory.previewer.is_playing());
        let mut cue_block = vec![0.0_f32; 512 * 2];
        studio.factory.previewer.shared.render(&mut cue_block, 2);
        let cue_peak = cue_block.iter().fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!(cue_peak > 0.2, "the cue stream is audibly active: {cue_peak}");

        let with_cue_path = out_dir.join("stem-with-cue.wav");
        let schedule = studio.compiled_arrangement_schedule();
        let graph = studio.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &schedule, frames, &with_cue_path, PREVIEW_RATE).unwrap();
        let bytes_after = fs::read(&with_cue_path).unwrap();
        assert_eq!(bytes_before, bytes_after, "cue audio must not reach a rendered stem");
        assert_eq!(studio.project, before_project, "previewing never edits the project");
        assert!(studio.factory.previewer.is_playing(), "the cue stayed active through the export");

        // Save a short cue capture next to the stem pair as synthetic audio
        // evidence (private temp only unless the evidence directory is set).
        let cue_path = out_dir.join("cue-output.wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: PREVIEW_RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(&cue_path, spec).unwrap();
        let mut rendered = Vec::new();
        let mut block = vec![0.0_f32; 480 * 2];
        for _ in 0..10 {
            studio.factory.previewer.shared.render(&mut block, 2);
            rendered.extend_from_slice(&block);
        }
        let cue_render_peak = rendered.iter().fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!(cue_render_peak > 0.2);
        for sample in &rendered {
            writer.write_sample(*sample).unwrap();
        }
        writer.finalize().unwrap();
        println!(
            "460 cue proof: stem {frames} frames peak {peak:.4}, cue block peak {cue_peak:.4}, cue capture peak {cue_render_peak:.4}, bytes equal {}",
            bytes_before.len()
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn auto_preview_off_keeps_rows_selectable_and_changes_no_project_state() {
        use egui::{Event, PointerButton, RawInput};
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = Studio::with_sample_rate(44_100);
        studio.library.auto_preview = false;
        studio.factory.kind = FactoryKind::All;
        studio.factory.library = Some(Arc::new(ContentLibrary {
            root: PathBuf::from("/test"),
            packs: vec![InstalledPack {
                dir: PathBuf::from("/test/p"),
                manifest: daw_core::content::PackManifest {
                    id: "p".into(),
                    name: "Fixture".into(),
                    ..Default::default()
                },
                assets: vec![AssetRecord {
                    id: "p:s".into(),
                    name: "Test Sample".into(),
                    path: "s.wav".into(),
                    kind: "one-shot".into(),
                    ..Default::default()
                }],
            }],
            errors: vec![],
        }));
        let before = studio.project.clone();
        let mut time = 0.0;
        let mut frame = |events: Vec<Event>| {
            time += 0.05;
            ctx.run(RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 900.0))),
                time: Some(time),
                events,
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.factory_browser(ui, ""));
            })
        };
        let output = frame(vec![]);
        let pos = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == "Test Sample" => Some(text.pos + Vec2::new(4.0, 5.0)),
            _ => None,
        }).expect("fixture row is drawn");
        let _ = frame(vec![Event::PointerMoved(pos)]);
        for _ in 0..2 {
            let _ = frame(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
            let _ = frame(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
        }
        assert_eq!(studio.factory.selected, Some(FactoryRow::Sound(0, 0)));
        assert!(studio.factory.previewer.track().is_none(), "click only selects when auto-preview is off");
        assert!(!studio.factory.previewer.is_loading());
        assert!(studio.factory.previewer.error.is_none());
        assert_eq!(studio.project, before);
    }

    #[test]
    fn preview_player_draws_the_real_waveform_and_matched_tempo() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        let wav = PathBuf::from("matched.wav");
        let peaks: Arc<[f32]> = Arc::from(vec![0.1_f32, 0.8, 0.4, 0.2, 0.9, 0.05, 0.3, 0.6]);
        studio.factory.volume = 0.7;
        studio.factory.previewer.set_volume(0.7);
        studio.factory.previewer.track = Some(PreviewTrack {
            id: "p:loop".into(),
            name: "Test Loop".into(),
            path: wav.clone(),
            source_pack_root: None,
            presentation: None,
            hint: PreviewSoundHint::default(),
        });
        studio.factory.previewer.peaks = Some((wav, Arc::clone(&peaks), 48_000));
        studio.factory.previewer.tempo_match = Some(PreviewTempoMatch {
            source_bpm: 90.0,
            target_bpm: 120.0,
            speed: 4.0 / 3.0,
        });
        *studio.factory.previewer.shared.playback.lock().unwrap() = PreviewPlayback {
            frames: Some(Arc::from(vec![StereoFrame { left: 0.5, right: 0.5 }; 48_000])),
            position: 12_000,
            playing: true,
        };
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 120.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.factory_preview_player(ui));
            },
        );
        let mut labels = Vec::new();
        fn collect(shape: &egui::epaint::Shape, labels: &mut Vec<String>, segments: &mut usize) {
            match shape {
                egui::epaint::Shape::Text(text) => labels.push(text.galley.text().to_string()),
                egui::epaint::Shape::LineSegment { .. } => *segments += 1,
                egui::epaint::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, labels, segments);
                    }
                }
                _ => {}
            }
        }
        let mut segments = 0usize;
        for shape in &output.shapes {
            collect(&shape.shape, &mut labels, &mut segments);
        }
        assert!(labels.iter().any(|label| label == "120 bpm"), "{labels:?}");
        assert!(labels.iter().any(|label| label == "Test Loop"), "{labels:?}");
        assert!(segments >= peaks.len(), "waveform bars are drawn from the peaks: {segments}");
    }

    fn run_production_stems_job(studio: &mut Studio, destination: &Path) -> Vec<Vec<u8>> {
        let stage = destination.join(".stage");
        fs::create_dir_all(&stage).unwrap();
        studio.export_job = Some(ArrangementExportJob {
            options: ExportOptions {
                content: ExportContent::Stems,
                ..ExportOptions::default()
            },
            project: studio.project.clone(),
            rate: 48_000,
            project_path: None,
            start: 0,
            end: 4_000,
            outputs: [1, 2]
                .into_iter()
                .map(|id| ExportOutput {
                    channel: Some(id),
                    name: format!("stem-{id}.wav"),
                })
                .collect(),
            rendered: Vec::new(),
            completed: Vec::new(),
            stage,
            destination: destination.to_path_buf(),
            cancel: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            result: None,
        });
        studio.poll_arrangement_export();
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while studio.export_job.is_some() {
            assert!(std::time::Instant::now() < deadline, "stems export timed out");
            studio.poll_arrangement_export();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
        (1..=2)
            .map(|id| fs::read(destination.join(format!("stem-{id}.wav"))).unwrap())
            .collect()
    }

    fn stem_fixture(dir: &Path, name: &str, hz: f32, amplitude: f32) -> PathBuf {
        let path = dir.join(name);
        let mut interleaved = Vec::with_capacity(9_600);
        for index in 0..4_800 {
            let sample = (std::f32::consts::TAU * hz * index as f32 / 48_000.0).sin() * amplitude;
            interleaved.push(sample);
            interleaved.push(sample);
        }
        write_export_wav(
            &path,
            48_000,
            None,
            DitherMode::Truncation,
            std::iter::once(Ok(interleaved)),
        )
        .unwrap();
        path
    }

    /// Decode the exported float WAV and report left-channel first-4000-frame
    /// RMS, peak and zero crossings so silence or identical fixtures fail.
    fn stem_pcm_stats(bytes: &[u8]) -> (f32, f32, usize) {
        let mut reader = hound::WavReader::new(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(reader.spec().channels, 2);
        assert_eq!(reader.spec().sample_rate, 48_000);
        let left: Vec<f32> = reader
            .samples::<f32>()
            .map(|sample| sample.unwrap())
            .collect::<Vec<_>>()
            .chunks_exact(2)
            .map(|channels| channels[0])
            .take(4_000)
            .collect();
        assert_eq!(left.len(), 4_000);
        let peak = left.iter().fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        let rms = (left.iter().map(|sample| sample * sample).sum::<f32>() / left.len() as f32).sqrt();
        let crossings = left
            .windows(2)
            .filter(|pair| pair[0].is_sign_positive() != pair[1].is_sign_positive())
            .count();
        (rms, peak, crossings)
    }

    #[test]
    fn production_per_channel_stems_are_isolated_from_an_active_cue() {
        let dir = preview_dir("production-stems-cue");
        let low = stem_fixture(&dir, "track-low-220.wav", 220.0, 0.4);
        let high = stem_fixture(&dir, "track-high-660.wav", 660.0, 0.15);
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("stems cue proof", Tempo::from_bpm(120.0).unwrap());
        for (track_id, wav) in [(1, low.clone()), (2, high.clone())] {
            let mut track = Track::new(track_id, format!("Track {track_id}"), TrackKind::Audio);
            track.clips.push(printed_clip(track_id + 10, wav.clone(), 0, PPQ * 2));
            studio.project.tracks.push(track);
        }
        let before_project = studio.project.clone();
        let baseline_dir = dir.join("baseline");
        let cue_dir = dir.join("with-cue");
        fs::create_dir_all(&baseline_dir).unwrap();
        fs::create_dir_all(&cue_dir).unwrap();
        let baseline = run_production_stems_job(&mut studio, &baseline_dir);
        assert_ne!(baseline[0], baseline[1], "the two tracks carry distinct exported PCM");
        let (low_rms, low_peak, low_crossings) = stem_pcm_stats(&baseline[0]);
        let (high_rms, high_peak, high_crossings) = stem_pcm_stats(&baseline[1]);
        assert!(
            low_peak > 0.15 && low_rms > 0.15 && high_peak > 0.05 && high_rms > 0.05,
            "decoded PCM must be non-silent (low peak {low_peak}, rms {low_rms}; high peak {high_peak}, rms {high_rms})"
        );
        assert!(
            low_rms > high_rms * 2.0,
            "distinct fixture levels survive export: low rms {low_rms}, high rms {high_rms}"
        );
        assert!(
            high_crossings > low_crossings * 2 && low_crossings > 10,
            "distinct fixture pitches survive export: low {low_crossings}, high {high_crossings} crossings"
        );

        // A loud cue tone on the dedicated preview output while the production
        // per-channel stem job renders and publishes each requested stem.
        let cue_frames: Arc<[StereoFrame]> = (0..48_000)
            .map(|index| {
                let sample = (std::f32::consts::TAU * 1_000.0 * index as f32 / 48_000.0).sin() * 0.5;
                StereoFrame { left: sample, right: sample }
            })
            .collect::<Vec<_>>()
            .into();
        studio.factory.volume = 0.7;
        studio.factory.previewer.set_volume(0.7);
        studio.factory.previewer.track = Some(PreviewTrack {
            id: "cue:stem-proof".into(),
            name: "cue proof tone".into(),
            path: low,
            source_pack_root: None,
            presentation: None,
            hint: PreviewSoundHint::default(),
        });
        *studio.factory.previewer.shared.playback.lock().unwrap() = PreviewPlayback {
            frames: Some(Arc::clone(&cue_frames)),
            position: 0,
            playing: true,
        };
        let mut cue_block = vec![0.0_f32; 512 * 2];
        studio.factory.previewer.shared.render(&mut cue_block, 2);
        let cue_peak = cue_block.iter().fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!(cue_peak > 0.2, "the cue output is active: {cue_peak}");

        studio.export_summary = None;
        studio.error = None;
        let with_cue = run_production_stems_job(&mut studio, &cue_dir);
        assert_eq!(baseline, with_cue, "per-channel stems must be bit-identical with an active cue");
        let (cue_low_rms, _, _) = stem_pcm_stats(&with_cue[0]);
        let (cue_high_rms, _, _) = stem_pcm_stats(&with_cue[1]);
        assert!((cue_low_rms - low_rms).abs() < 1.0e-6 && (cue_high_rms - high_rms).abs() < 1.0e-6);
        assert_eq!(studio.project, before_project, "rendering stems with a cue never edits the project");
        assert!(studio.factory.previewer.is_playing(), "the cue stays active through stem export");
        assert!(
            studio
                .export_summary
                .as_ref()
                .is_some_and(|summary| summary.len() == 2),
            "both production stems were published"
        );
        let _ = fs::remove_dir_all(dir);
    }
}
