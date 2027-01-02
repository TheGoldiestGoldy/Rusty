// SPDX-License-Identifier: GPL-3.0-or-later
// FACTORY: third-party content packs in the Library, the MULTI-SAMPLER
// device, sample audition and the Credits & Licences window.
//
// Packs live outside the project (daw_core::content). The index is read on a
// worker thread at start-up; searching and filtering run over the in-memory
// index and only recompute when the query or a filter changes. Rows are
// virtualised, so tens of thousands of sounds stay responsive. Audition uses
// its own small output stream, so it works whether or not the project plays.

use super::*;

use daw_core::recorded::{LoadBudget, RecordedCatalogue};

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
pub(super) struct PreviewSoundHint {
    loop_kind: Option<bool>,
    pub(super) bpm: Option<f64>,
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
pub(super) struct PreviewShared {
    pub(super) playback: std::sync::Mutex<PreviewPlayback>,
    pub(super) looping: std::sync::atomic::AtomicBool,
    volume_bits: std::sync::atomic::AtomicU32,
}

#[derive(Default)]
pub(super) struct PreviewPlayback {
    pub(super) frames: Option<Arc<[StereoFrame]>>,
    pub(super) position: usize,
    pub(super) playing: bool,
}

impl PreviewShared {
    pub(super) fn stop(&self) {
        let mut playback = self.playback.lock().unwrap();
        playback.playing = false;
        playback.position = 0;
    }

    pub(super) fn render(&self, data: &mut [f32], channels: usize) {
        let Ok(mut playback) = self.playback.try_lock() else {
            data.fill(0.0);
            return;
        };
        let PreviewPlayback {
            frames,
            position,
            playing,
        } = &mut *playback;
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

const AUDITIONING_SAMPLE: &str =
    "auditioning sample · drag it onto an audio track or pad to place it";

/// How a preview should follow the running project tempo. Only built while
/// the transport plays; stopping or a plain click previews the raw sound.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TempoMatchRequest {
    pub(super) project_bpm: f64,
    /// Tempo metadata from the asset, when the library already knows it.
    pub(super) source_bpm: Option<f64>,
    /// `Some(true)` for loops and musical previews, `Some(false)` for
    /// one-shots, `None` to decide from duration and detected tempo.
    loop_kind: Option<bool>,
}

/// What the player announces when a preview was time-matched.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PreviewTempoMatch {
    pub(super) source_bpm: f64,
    target_bpm: f64,
    pub(super) speed: f64,
}

/// One finished audition decode, peaks and tempo already measured off the
/// UI thread.
pub(super) struct PreviewDecoded {
    pub(super) frames: Arc<[StereoFrame]>,
    pub(super) peaks: Arc<[f32]>,
    /// `Some(None)` means the sound has no clear tempo.
    pub(super) tempo: Option<Option<daw_engine::tempo::TempoEstimate>>,
    pub(super) matched: Option<PreviewTempoMatch>,
}

pub(super) type PreviewLoad = mpsc::Receiver<Result<PreviewDecoded, String>>;

/// One preview decode/analysis/warp failure. Cancellation is normal when a
/// newer click or Stop supersedes a job; it is never shown as an error.
#[derive(Debug)]
pub(super) enum PreviewFailure {
    Cancelled,
    Message(String),
}

impl PreviewFailure {
    pub(super) fn message(error: impl ToString) -> Self {
        Self::Message(error.to_string())
    }
}

fn preview_cancelled(cancel: &PreviewAtomicBool) -> bool {
    cancel.load(Ordering::Acquire)
}

/// User-facing status context for an asynchronous preview attempt.
#[derive(Clone, Debug)]
pub(super) struct PreviewPresentation {
    loading_status: String,
    playing_status: String,
    failure_prefix: String,
    diagnostics: Option<String>,
}

/// The item named in the player under the factory credits box.
#[derive(Clone, Debug)]
pub(super) struct PreviewTrack {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) path: PathBuf,
    /// Canonical pack boundary for raw-fallback sources; reopened playback
    /// must stay inside this boundary off the UI thread.
    source_pack_root: Option<PathBuf>,
    /// Loading/success/failure status context for async audition completion.
    presentation: Option<PreviewPresentation>,
    /// Tempo metadata from the browsed row, kept so PLAY can recompute the
    /// match from the current transport position instead of reusing a stale
    /// tempo from an earlier playhead.
    pub(super) hint: PreviewSoundHint,
}

/// One preview request handled by the single persistent audition worker.
pub(super) struct PreviewJob {
    pub(super) path: PathBuf,
    source_pack_root: Option<PathBuf>,
    pub(super) rate: u32,
    pub(super) tempo_match: Option<TempoMatchRequest>,
    pub(super) cancel: Arc<PreviewAtomicBool>,
    pub(super) result: mpsc::Sender<Result<PreviewDecoded, String>>,
}

#[derive(Default)]
pub(super) struct PreviewQueueState {
    pub(super) pending: Option<PreviewJob>,
    pub(super) current: Option<Arc<PreviewAtomicBool>>,
    pub(super) shutdown: bool,
}

/// At most one running job and one latest pending job. Submitting a newer
/// audition cancels both the running and any queued earlier request, so rapid
/// clicks cannot accumulate detached decode/analysis/warp workers.
pub(super) struct PreviewQueue {
    pub(super) state: PreviewMutex<PreviewQueueState>,
    pub(super) ready: PreviewCondvar,
}

impl PreviewQueue {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: PreviewMutex::new(PreviewQueueState::default()),
            ready: PreviewCondvar::new(),
        })
    }

    pub(super) fn submit(&self, job: PreviewJob) {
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

    pub(super) fn shutdown(&self) {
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

    pub(super) fn next_job(&self) -> Option<PreviewJob> {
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

    pub(super) fn finish_current(&self, cancel: &Arc<PreviewAtomicBool>) {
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
pub(super) struct PreviewWorkerStats {
    pub(super) started: PreviewAtomicU64,
    pub(super) finished: PreviewAtomicU64,
    pub(super) cancelled: PreviewAtomicU64,
    pub(super) active: PreviewAtomicU64,
    pub(super) max_active: PreviewAtomicU64,
    /// Worker threads that have left the queue loop (including after a
    /// nonblocking teardown detached them).
    pub(super) exited: PreviewAtomicU64,
}

pub(super) struct PreviewWorker {
    pub(super) queue: Arc<PreviewQueue>,
    pub(super) handle: Option<std::thread::JoinHandle<()>>,
}

impl PreviewWorker {
    pub(super) fn spawn() -> std::io::Result<Self> {
        let (worker, _stats) = Self::spawn_with(execute_preview_job)?;
        Ok(worker)
    }

    pub(super) fn spawn_with(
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

/// Open a preview source once with nonblocking regular-file semantics. Raw
/// fallback sources must have a descriptor that resolves inside the canonical
/// pack root before any bytes are consumed.
fn open_preview_source(job: &PreviewJob) -> Result<std::fs::File, String> {
    open_preview_source_before(job, || {})
}

fn open_preview_source_before(
    job: &PreviewJob,
    before_open: impl FnOnce(),
) -> Result<std::fs::File, String> {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    if let Some(pack_root) = &job.source_pack_root {
        let metadata = std::fs::symlink_metadata(&job.path).map_err(|error| {
            format!("sound file is unavailable {}: {error}", job.path.display())
        })?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(format!(
                "sound file is not a regular file: {}",
                job.path.display()
            ));
        }
        let canonical = job.path.canonicalize().map_err(|error| {
            format!(
                "sound file cannot be resolved {}: {error}",
                job.path.display()
            )
        })?;
        if !canonical.starts_with(pack_root) {
            return Err(format!(
                "sound file is outside its pack: {}",
                job.path.display()
            ));
        }
    }
    before_open();
    // A pack must not reach outside itself, but people link their own samples.
    let links = if job.source_pack_root.is_some() {
        libc::O_NOFOLLOW
    } else {
        0
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC | links)
        .open(&job.path)
        .map_err(|error| format!("sound file is unavailable {}: {error}", job.path.display()))?;
    let opened_metadata = file
        .metadata()
        .map_err(|error| format!("sound file metadata {}: {error}", job.path.display()))?;
    if !opened_metadata.is_file() {
        return Err(format!(
            "sound file is not a regular file: {}",
            job.path.display()
        ));
    }
    if let Some(pack_root) = &job.source_pack_root {
        let fd_link = format!("/proc/self/fd/{}", file.as_raw_fd());
        let opened_path = std::fs::read_link(&fd_link).map_err(|error| {
            format!(
                "sound file cannot be verified {}: {error}",
                job.path.display()
            )
        })?;
        let opened_text = opened_path.to_string_lossy();
        let normalized = opened_text
            .strip_suffix(" (deleted)")
            .unwrap_or(&opened_text);
        if !Path::new(normalized).starts_with(pack_root) {
            return Err(format!(
                "sound file is outside its pack: {}",
                job.path.display()
            ));
        }
    }
    Ok(file)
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
pub(super) enum RawFallbackTarget {
    Instrument { pack: usize, index: usize },
    Kit { pack: usize, index: usize },
}

/// Outcome of resolving a raw fallback source. Missing assets and mapping
/// errors stay distinct so a broken mapping is never offered to the decoder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RawFallbackResult {
    Audio(RawFallbackAudio),
    MissingSource(PathBuf),
    Error(String),
}

/// A validated raw fallback source with the canonical pack boundary that must
/// still contain it when the decode worker reopens it (including on replay).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RawFallbackAudio {
    pub(super) path: PathBuf,
    pack_root: PathBuf,
}

pub(super) struct RawFallbackJob {
    pub(super) library: Arc<ContentLibrary>,
    pub(super) target: RawFallbackTarget,
    pub(super) cancel: Arc<PreviewAtomicBool>,
    pub(super) result: mpsc::Sender<RawFallbackResult>,
}

#[derive(Default)]
pub(super) struct RawFallbackQueueState {
    pub(super) pending: Option<RawFallbackJob>,
    pub(super) current: Option<Arc<PreviewAtomicBool>>,
    pub(super) shutdown: bool,
}

/// Single-worker, latest-only queue for raw fallback mapping. Mirrors the
/// audition queue: a newer click cancels the running and queued lookup.
pub(super) struct RawFallbackQueue {
    pub(super) state: PreviewMutex<RawFallbackQueueState>,
    pub(super) ready: PreviewCondvar,
}

impl RawFallbackQueue {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: PreviewMutex::new(RawFallbackQueueState::default()),
            ready: PreviewCondvar::new(),
        })
    }

    pub(super) fn submit(&self, job: RawFallbackJob) {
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

    pub(super) fn shutdown(&self) {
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

    pub(super) fn next_job(&self) -> Option<RawFallbackJob> {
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

    pub(super) fn finish_current(&self, cancel: &Arc<PreviewAtomicBool>) {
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

pub(super) struct RawFallbackWorker {
    pub(super) queue: Arc<RawFallbackQueue>,
    pub(super) handle: Option<std::thread::JoinHandle<()>>,
}

impl RawFallbackWorker {
    pub(super) fn spawn() -> std::io::Result<Self> {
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
pub(super) type TextReadHook = Option<(PathBuf, std::sync::mpsc::Sender<()>)>;

#[cfg(test)]
fn text_read_hook() -> &'static std::sync::Mutex<TextReadHook> {
    static HOOK: std::sync::OnceLock<std::sync::Mutex<TextReadHook>> = std::sync::OnceLock::new();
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
        return Err("opened file is outside its pack".into());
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
            "instrument mapping is outside its pack: {}",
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
            return Err(format!("include is outside its pack: {name}"));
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
    let parsed = match daw_core::sfz::parse_sfz_cancellable(&text, &mut include, &|| {
        preview_cancelled(cancel)
    }) {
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
                        "sample path is outside its pack: {}",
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
            return RawFallbackResult::Error(format!("kit pad path is unsafe: {}", pad.path));
        };
        match path.canonicalize() {
            Ok(canonical) => {
                if !canonical.starts_with(&pack_root) {
                    return RawFallbackResult::Error(format!(
                        "kit pad is outside its pack: {}",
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
        .unwrap_or_else(|| {
            RawFallbackResult::Error(format!("drum kit {} has no pad samples", kit.name))
        })
}

pub(super) struct RawFallbackPending {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) hint: PreviewSoundHint,
    pub(super) receiver: mpsc::Receiver<RawFallbackResult>,
    pub(super) cancel: Arc<PreviewAtomicBool>,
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

pub(super) struct GuidedOutput {
    pub(super) rate: u32,
    opened: Option<OpenedOutput>,
}

struct OpenedOutput {
    stream: Option<cpal::Stream>,
    card: Option<Arc<daw_engine::alsa_reserve::CardReservation>>,
    shared: Arc<PreviewShared>,
    error: Arc<std::sync::atomic::AtomicU64>,
    generation: u64,
}

pub(super) struct SamplePreviewer {
    pub(super) stream: Option<cpal::Stream>,
    /// Held while `stream` may have a card open itself.
    card: Option<Arc<daw_engine::alsa_reserve::CardReservation>>,
    pub(super) rate: u32,
    pub(super) shared: Arc<PreviewShared>,
    pub(super) loading: Option<(PathBuf, PreviewLoad)>,
    /// Peak envelope of the last auditioned file, for the waveform view.
    pub(super) peaks: Option<(PathBuf, Arc<[f32]>, usize)>,
    pub(super) track: Option<PreviewTrack>,
    pub(super) looping: bool,
    guided_playback: bool,
    /// Stream error generation (0 means no pending failure; generation+1
    /// identifies the failed stream). A stale callback from an earlier stream
    /// cannot fail a newer audition.
    stream_error: Arc<std::sync::atomic::AtomicU64>,
    /// Monotonic generation of the current output stream.
    stream_generation: u64,
    pub(super) error: Option<String>,
    /// Tempo of the last auditioned file, measured in its decode thread.
    /// Display only: previewing never changes a project.
    pub(super) tempo: Option<Option<daw_engine::tempo::TempoEstimate>>,
    /// The last preview's tempo match, when the transport was playing.
    pub(super) tempo_match: Option<PreviewTempoMatch>,
    /// One persistent worker for all auditions. It cancels superseded work
    /// instead of spawning a detached thread per click.
    pub(super) worker: Option<PreviewWorker>,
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
    pub(super) clear_generation: u64,
    /// Bumped only by new library requests, so they invalidate a guided
    /// comparison even when they reuse its output stream.
    library_generation: u64,
    /// Tests exercise the real decode worker without opening a sound device.
    #[cfg(test)]
    pub(super) test_stream_ready: bool,
    #[cfg(test)]
    fail_raw_worker_spawn: bool,
}

impl Default for SamplePreviewer {
    fn default() -> Self {
        let shared = Arc::new(PreviewShared::default());
        shared
            .volume_bits
            .store(0.7_f32.to_bits(), Ordering::Relaxed);
        Self {
            stream: None,
            card: None,
            rate: 0,
            shared,
            loading: None,
            peaks: None,
            track: None,
            looping: false,
            guided_playback: false,
            stream_error: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            stream_generation: 0,
            error: None,
            tempo: None,
            tempo_match: None,
            worker: None,
            current_cancel: None,
            last_completion: None,
            raw_fallback: None,
            raw_worker: None,
            clear_generation: 0,
            library_generation: 0,
            #[cfg(test)]
            test_stream_ready: false,
            #[cfg(test)]
            fail_raw_worker_spawn: false,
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
            self.stream_generation = self.stream_generation.wrapping_add(1);
            return Ok(());
        }
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or("no audio output for audition")?;
        // Before anything opens its PCM.
        let id = device.id().map_err(|e| e.to_string())?;
        let card = daw_engine::alsa_reserve::reserve(&id).map_err(|refusal| refusal.to_string())?;
        let config = device.default_output_config().map_err(|e| e.to_string())?;
        if config.sample_format() != cpal::SampleFormat::F32 {
            return Err("audition needs a float output".into());
        }
        let channels = usize::from(config.channels()).max(1);
        let rate = config.sample_rate();
        let shared = Arc::clone(&self.shared);
        let stream_error = Arc::clone(&self.stream_error);
        self.stream_generation = self.stream_generation.wrapping_add(1);
        let error_generation = self.stream_generation.wrapping_add(1);
        let stream = device
            .build_output_stream(
                config.config(),
                move |data: &mut [f32], _| shared.render(data, channels),
                move |_error| {
                    stream_error.fetch_max(error_generation, Ordering::AcqRel);
                },
                None,
            )
            .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        self.rate = rate;
        self.stream = Some(stream);
        self.card = card;
        Ok(())
    }

    pub(super) fn output_generation(&self) -> (u64, u64, u64) {
        (
            self.clear_generation,
            self.stream_generation,
            self.library_generation,
        )
    }

    /// Snapshot only the open rate or an instruction to open a private
    /// stream on the comparison worker. No driver calls on the UI thread.
    pub(super) fn guided_output_worker(
        &self,
    ) -> impl FnOnce() -> Result<GuidedOutput, String> + Send + use<> {
        let rate = self.stream.as_ref().map(|_| self.rate);
        let generation = self.stream_generation;
        #[cfg(test)]
        let test_stream_ready = self.test_stream_ready;
        move || {
            if let Some(rate) = rate {
                return Ok(GuidedOutput { rate, opened: None });
            }
            let mut worker = Self::default();
            worker.stream_generation = generation;
            #[cfg(test)]
            {
                worker.test_stream_ready = test_stream_ready;
            }
            worker.ensure_stream()?;
            Ok(GuidedOutput {
                rate: worker.rate,
                opened: Some(OpenedOutput {
                    stream: worker.stream.take(),
                    card: worker.card.take(),
                    shared: Arc::clone(&worker.shared),
                    error: Arc::clone(&worker.stream_error),
                    generation: worker.stream_generation,
                }),
            })
        }
    }

    /// The caller checks the output generation before receiving a stream,
    /// so a competing library request always wins.
    pub(super) fn adopt_guided_output(&mut self, output: GuidedOutput) {
        if let Some(opened) = output.opened {
            debug_assert!(self.stream.is_none());
            let volume = self.shared.volume_bits.load(Ordering::Relaxed);
            opened.shared.volume_bits.store(volume, Ordering::Relaxed);
            opened.shared.looping.store(self.looping, Ordering::Relaxed);
            self.shared = opened.shared;
            self.stream = opened.stream;
            self.card = opened.card;
            self.stream_generation = opened.generation;
            self.stream_error = opened.error;
            self.rate = output.rate;
        }
    }

    pub(super) fn play_guided_frames(
        &mut self,
        frames: Arc<[StereoFrame]>,
        output_rate: u32,
    ) -> Result<(), String> {
        if output_rate != self.rate || frames.is_empty() {
            return Err("audition output changed; prepare the comparison again".into());
        }
        #[cfg(not(test))]
        if self.stream.is_none() {
            return Err("audition output is unavailable".into());
        }
        let generation = self.stream_generation;
        self.forget_item();
        // Forgetting the old item can retire a failed stream.
        if self.stream_generation != generation
            || self.stream_error.load(Ordering::Acquire) == self.stream_generation.wrapping_add(1)
        {
            return Err("audition output was lost; prepare the comparison again".into());
        }
        // The excerpt plays once. `looping` keeps the user's choice for `stop`.
        self.shared.looping.store(false, Ordering::Relaxed);
        let old = std::mem::replace(
            &mut *self.shared.playback.lock().unwrap(),
            PreviewPlayback {
                frames: Some(frames),
                position: 0,
                playing: true,
            },
        );
        drop(old);
        self.guided_playback = true;
        self.error = None;
        Ok(())
    }

    /// The guided owner can stop its own playback without stopping a newer
    /// library audition that has already taken the output stream.
    pub(super) fn stop_guided_frames(&mut self) {
        if self.guided_playback {
            self.forget_item();
        }
    }

    /// Start a named preview. The previous voice is stopped and its work
    /// cancelled before the new file is submitted to the single worker, so
    /// rapid clicks never layer two items or accumulate detached jobs.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn play_track(
        &mut self,
        path: PathBuf,
        source_pack_root: Option<PathBuf>,
        id: String,
        name: String,
        tempo_match: Option<TempoMatchRequest>,
        hint: PreviewSoundHint,
        presentation: Option<PreviewPresentation>,
    ) {
        self.library_generation = self.library_generation.wrapping_add(1);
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

    pub(super) fn replay(&mut self, tempo_match: Option<TempoMatchRequest>) {
        let Some(track) = self.track.clone() else {
            return;
        };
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

    fn drop_stream(&mut self) {
        self.stream = None;
        self.card = None;
        self.stream_generation = self.stream_generation.wrapping_add(1);
    }

    pub(super) fn stop(&mut self) {
        let guided = std::mem::take(&mut self.guided_playback);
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
        if self.stream_error.swap(0, Ordering::AcqRel) == self.stream_generation.wrapping_add(1) {
            self.drop_stream();
        }
        if guided {
            // Retire temporary audition audio off the callback, including on
            // takeover by a library preview or a project replacement.
            let previous = std::mem::take(&mut *self.shared.playback.lock().unwrap());
            drop(previous);
            self.shared.looping.store(self.looping, Ordering::Relaxed);
        } else {
            self.shared.stop();
        }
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
    ) -> Result<(), String> {
        self.forget_for_library_request();
        if self.raw_worker.is_none() {
            #[cfg(test)]
            if self.fail_raw_worker_spawn {
                let error = "preview worker failed: injected raw source worker failure".to_owned();
                self.error = Some(error.clone());
                return Err(error);
            }
            match RawFallbackWorker::spawn() {
                Ok(worker) => self.raw_worker = Some(worker),
                Err(error) => {
                    let error = format!("preview worker failed: {error}");
                    self.error = Some(error.clone());
                    return Err(error);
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
        self.raw_fallback = Some(RawFallbackPending {
            id,
            name,
            hint,
            receiver,
            cancel,
        });
        if let Some(worker) = &self.raw_worker {
            worker.queue.submit(job);
        }
        self.error = None;
        Ok(())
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
    pub(super) fn clear(&mut self) {
        self.forget_item();
        self.clear_generation = self.clear_generation.wrapping_add(1);
    }

    /// Forget the current preview for a new or rejected library request and
    /// invalidate its guided comparison.
    fn forget_for_library_request(&mut self) {
        self.library_generation = self.library_generation.wrapping_add(1);
        self.forget_item();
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
    pub(super) fn tempo(&self) -> Option<Option<daw_engine::tempo::TempoEstimate>> {
        self.tempo.clone()
    }

    /// Source and project tempo of the last matched preview, if any.
    pub(super) fn tempo_match(&self) -> Option<PreviewTempoMatch> {
        self.tempo_match
    }

    pub(super) fn set_volume(&self, volume: f32) {
        self.shared
            .volume_bits
            .store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub(super) fn set_loop(&mut self, looping: bool) {
        self.looping = looping;
        self.shared
            .looping
            .store(looping && !self.guided_playback, Ordering::Relaxed);
    }

    fn loop_enabled(&self) -> bool {
        self.looping
    }

    pub(super) fn track(&self) -> Option<&PreviewTrack> {
        self.track.as_ref()
    }

    pub(super) fn is_playing(&self) -> bool {
        self.shared.playback.lock().unwrap().playing
    }

    pub(super) fn is_loading(&self) -> bool {
        self.loading.is_some()
    }

    pub(super) fn is_active(&self) -> bool {
        self.is_playing() || self.is_loading() || self.is_resolving_raw()
    }

    fn take_completion(&mut self) -> Option<(Option<PreviewPresentation>, Result<(), String>)> {
        self.last_completion.take()
    }

    /// Start playback once a decode finishes. Returns true while busy.
    pub(super) fn poll(&mut self) -> bool {
        let error_generation = self.stream_error.swap(0, Ordering::AcqRel);
        if self.stream_generation > 0 && error_generation == self.stream_generation.wrapping_add(1)
        {
            self.drop_stream();
            // A pending mapping hasn't requested an output stream yet.
            if self.raw_fallback.is_some() {
                return true;
            }
            let presentation = self
                .track
                .as_ref()
                .and_then(|track| track.presentation.clone());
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
                    let old = std::mem::replace(
                        &mut *self.shared.playback.lock().unwrap(),
                        PreviewPlayback {
                            frames: Some(decoded.frames),
                            position: 0,
                            playing: true,
                        },
                    );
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
    pub(super) fn progress_fraction(&self) -> Option<f32> {
        let (_, _, length) = self.peaks.as_ref()?;
        let length = (*length).max(1) as f32;
        Some((self.shared.playback.lock().unwrap().position as f32 / length).clamp(0.0, 1.0))
    }

    /// Playback position as a fraction of the auditioned file.
    pub(super) fn progress(&self) -> Option<f32> {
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
    let sample = match (tag, width) {
        (1, 1) => (f32::from(bytes[0]) - 128.0) / 128.0,
        (1, 2) => f32::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32768.0,
        (1, 3) => (i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]) >> 8) as f32 / 8_388_608.0,
        (1, 4) => {
            i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32 / 2_147_483_648.0
        }
        (3, 4) => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        (3, 8) => f64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]) as f32,
        _ => {
            return Err(AudioLoadError::Decode(
                "wav: unsupported sample format".into(),
            ));
        }
    };
    Ok(daw_engine::audio_file::usable_sample(sample))
}

pub(super) struct PlainWavResampler {
    pub(super) resampler: rubato::FftFixedInOut<f32>,
    wave_in: Vec<Vec<f32>>,
    wave_out: Vec<Vec<f32>>,
    discard: usize,
    emitted: u64,
    pub(super) output: Vec<StereoFrame>,
    pub(super) pending: usize,
    chunk_in: usize,
}

impl PlainWavResampler {
    pub(super) fn new(
        input_rate: u32,
        output_rate: u32,
    ) -> Result<Self, daw_engine::AudioLoadError> {
        use daw_engine::AudioLoadError;
        let resampler =
            rubato::FftFixedInOut::<f32>::new(input_rate as usize, output_rate as usize, 4096, 2)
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

    pub(super) fn push(&mut self, frame: StereoFrame) {
        self.wave_in[0][self.pending] = frame.left;
        self.wave_in[1][self.pending] = frame.right;
        self.pending += 1;
    }

    pub(super) fn full(&self) -> bool {
        self.pending == self.chunk_in
    }

    pub(super) fn process(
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

    pub(super) fn flush(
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
                return Err(AudioLoadError::Decode(format!("wav chunk header: {error}")));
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
            return Err(AudioLoadError::Decode(
                "wav: unsupported channel count".into(),
            ));
        }
        if input_rate == 0 {
            return Err(AudioLoadError::InvalidSampleRate);
        }
        if bits == 0 || bits % 8 != 0 {
            return Err(AudioLoadError::Decode(
                "wav: unsupported sample format".into(),
            ));
        }
        let width = bits / 8;
        if !matches!((tag, width), (1, 1..=4) | (3, 4 | 8)) {
            return Err(AudioLoadError::Decode(
                "wav: unsupported sample format".into(),
            ));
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
            let needed_bytes = input_frames_needed
                .saturating_sub(frames_read)
                .saturating_mul(frame_bytes as u64);
            let to_read = remaining_bytes.min(byte_buf.len() as u64).min(needed_bytes) as usize;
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
        return Err(PreviewFailure::message(
            "invalid file or project sample rate",
        ));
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
                                Err(daw_engine::AudioLoadError::TooLong) if limit_reached.get() => {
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

pub(super) type PreparedPreview = (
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

pub(super) enum MultiSlot {
    /// Waiting its turn: one instrument decodes at a time.
    Queued,
    Loading(
        mpsc::Receiver<Result<MultiSampleSet, String>>,
        Arc<LoadProgress>,
    ),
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
pub(super) struct MultiSampleCache {
    pub(super) slots: HashMap<SampleRef, MultiSlot>,
    pub(super) queue: std::collections::VecDeque<SampleRef>,
    pub(super) budget: Arc<std::sync::Mutex<LoadBudget>>,
    pub(super) abandoned: HashSet<SampleRef>,
}

impl Default for MultiSampleCache {
    fn default() -> Self {
        Self::with_budget(LoadBudget::detect())
    }
}

/// Status of one MULTI-SAMPLER instrument for the UI.
pub(super) enum MultiStatus {
    Loading(usize, usize),
    Ready(Arc<MultiSampleSet>),
    Failed(String),
}

pub(super) fn sfz_location(sfz: &SampleRef) -> Option<(PathBuf, Option<PathBuf>)> {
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
    let parsed = daw_engine::sfz_file::parse_sfz_file(path)?;
    let mut names: Vec<&str> = parsed
        .regions
        .iter()
        .filter(|r| r.lochan <= 1 && r.hichan >= 1)
        .map(|r| r.sample.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    let mut total = 0u64;
    for name in names {
        // A missing file is reported by the decoder; it adds nothing here.
        let Ok(meta) = std::fs::metadata(dir.join(name)) else {
            continue;
        };
        let factor = match Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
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
        self.budget
            .lock()
            .map_or((0, 0), |b| (b.in_use(), b.limit()))
    }

    pub(super) fn request(&mut self, sfz: &SampleRef) {
        if self.slots.contains_key(sfz) {
            self.abandoned.remove(sfz);
            return;
        }
        if sfz_location(sfz).is_none() {
            self.slots
                .insert(sfz.clone(), MultiSlot::Failed("not an sfz file".into()));
            return;
        }
        self.slots.insert(sfz.clone(), MultiSlot::Queued);
        self.queue.push_back(sfz.clone());
        self.pump();
    }

    /// Start the next queued load when none is running.
    pub(super) fn pump(&mut self) {
        if self
            .slots
            .values()
            .any(|slot| matches!(slot, MultiSlot::Loading(..)))
        {
            return;
        }
        while let Some(sfz) = self.queue.pop_front() {
            if !matches!(self.slots.get(&sfz), Some(MultiSlot::Queued)) {
                continue; // cancelled while waiting
            }
            let Some((path, boundary)) = sfz_location(&sfz) else {
                continue;
            };
            let estimate = match &sfz {
                SampleRef::Content { pack, path } => RecordedCatalogue::embedded()
                    .get(pack, path)
                    .map(|patch| patch.decoded_bytes),
                _ => None,
            };
            let progress = Arc::new(LoadProgress::default());
            let (sender, receiver) = mpsc::channel();
            let job_progress = Arc::clone(&progress);
            let budget = Arc::clone(&self.budget);
            let key = budget_key(&sfz);
            let spawned = std::thread::Builder::new()
                .name("rusty-sfz-load".into())
                .spawn(move || {
                    let _ = sender.send(load_within_budget(
                        &path,
                        boundary.as_deref(),
                        &job_progress,
                        &budget,
                        &key,
                        estimate,
                    ));
                });
            let slot = match spawned {
                Ok(_) => MultiSlot::Loading(receiver, progress),
                Err(error) => MultiSlot::Failed(error.to_string()),
            };
            self.slots.insert(sfz, slot);
            return;
        }
    }

    pub(super) fn settle(&mut self, sfz: &SampleRef, result: Result<MultiSampleSet, String>) {
        if self.abandoned.remove(sfz) {
            self.slots.remove(sfz);
            self.release(sfz);
            return;
        }
        self.slots.insert(
            sfz.clone(),
            match result {
                // The audio callback holds and reads it.
                Ok(set) => MultiSlot::Ready(daw_engine::process::shared(|| Arc::new(set))),
                Err(error) => MultiSlot::Failed(error),
            },
        );
    }

    pub(super) fn release(&self, sfz: &SampleRef) {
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
            let result = receiver
                .recv()
                .unwrap_or_else(|_| Err("loader stopped".into()));
            self.settle(&key, result);
        }
        self.pump();
    }

    pub(super) fn get(&mut self, sfz: &SampleRef, wait: bool) -> Option<Arc<MultiSampleSet>> {
        self.request(sfz);
        while wait
            && matches!(
                self.slots.get(sfz),
                Some(MultiSlot::Queued | MultiSlot::Loading(..))
            )
        {
            self.wait_loading();
        }
        match self.slots.get(sfz)? {
            MultiSlot::Ready(set) => Some(Arc::clone(set)),
            _ => None,
        }
    }

    pub(super) fn status(&self, sfz: &SampleRef) -> MultiStatus {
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

    pub(super) fn poll(&mut self) -> (bool, bool) {
        let mut loaded = false;
        let finished: Vec<(SampleRef, Result<MultiSampleSet, String>)> = self
            .slots
            .iter()
            .filter_map(|(key, slot)| {
                let MultiSlot::Loading(receiver, _) = slot else {
                    return None;
                };
                match receiver.try_recv() {
                    Ok(result) => Some((key.clone(), result)),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => {
                        Some((key.clone(), Err("loader stopped".into())))
                    }
                }
            })
            .collect();
        for (key, result) in finished {
            loaded |= result.is_ok() && !self.abandoned.contains(&key);
            self.settle(&key, result);
        }
        self.pump();
        let busy = self
            .slots
            .values()
            .any(|slot| matches!(slot, MultiSlot::Queued | MultiSlot::Loading(..)));
        (loaded, busy)
    }

    /// Drop instruments no track uses any more, to free their memory. Queued
    /// ones are cancelled; a running decode is discarded when it finishes.
    pub(super) fn retain(&mut self, used: &[SampleRef]) {
        let unused: Vec<SampleRef> = self
            .slots
            .keys()
            .filter(|key| !used.contains(key))
            .cloned()
            .collect();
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
        budget
            .lock()
            .map_err(|_| "memory budget unavailable".to_string())?
            .try_reserve(key, bytes)
            .map_err(|error| error.to_string())
    };
    let estimate = match catalogue_estimate {
        Some(bytes) => bytes,
        None => estimate_sfz_decoded_bytes(path)?,
    };
    reserve(estimate)?;
    let outcome = load_multisample(path, boundary, progress)
        .and_then(|set| reserve(set.memory_bytes as u64).map(|()| set));
    if outcome.is_err()
        && let Ok(mut budget) = budget.lock()
    {
        budget.release(key);
    }
    outcome
}

/// "piano_keys" -> "piano keys" (catalogue families), other names unchanged.
/// What to tell the user when a track names a pack that is not installed. The
/// saved reference stays in the project; nothing else is substituted.
fn missing_pack_notice(pack: &str, sfz_path: &str) -> String {
    let size = RecordedCatalogue::embedded()
        .get(pack, sfz_path)
        .map_or(String::new(), |patch| {
            format!(
                " (about {:.0} MB of audio)",
                patch.decoded_bytes as f64 / 1e6
            )
        });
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

pub(super) fn project_multisamplers(project: &Project) -> Vec<SampleRef> {
    let mut samples = Vec::new();
    let mut collect = |device: &BuiltinInstrument| {
        samples.extend(
            device
                .multisampler
                .as_ref()
                .and_then(|state| state.sfz.clone()),
        );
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
pub(super) enum FactoryKind {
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
pub(super) enum FactoryLicence {
    Any,
    Cc0,
    By,
    BySa,
}

impl FactoryLicence {
    pub(super) fn accepts(self, id: &str) -> bool {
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
pub(super) enum FactoryRow {
    Instrument(u16, u16),
    Kit(u16, u16),
    Sound(u16, u32),
}

pub(super) type FactoryLoad = (ContentLibrary, f64, PreviewManifest, Option<String>);

pub(super) struct FactoryUi {
    pub(super) library: Option<Arc<ContentLibrary>>,
    /// Generated preview manifest (empty when the install has no previews).
    pub(super) previews: Option<Arc<PreviewManifest>>,
    /// Why an existing preview manifest could not be read. A missing manifest
    /// is just "not generated yet"; this is a broken preview install path.
    preview_error: Option<String>,
    pub(super) loading: Option<mpsc::Receiver<FactoryLoad>>,
    index_ms: f64,
    pub(super) kind: FactoryKind,
    pub(super) licence: FactoryLicence,
    pub(super) family: Option<String>,
    pub(super) pack: Option<String>,
    pub(super) rows: Vec<FactoryRow>,
    rows_key: String,
    pub(super) selected: Option<FactoryRow>,
    pub(super) favourites: BTreeSet<String>,
    recent: Vec<String>,
    pub(super) previewer: SamplePreviewer,
    pub(super) volume: f32,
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
    content_root()?
        .parent()
        .map(|dir| dir.join("factory-browser.json"))
}

fn load_factory_prefs() -> (BTreeSet<String>, Vec<String>) {
    let Some(path) = factory_prefs_path() else {
        return Default::default();
    };
    let Ok(text) = fs::read_to_string(path) else {
        return Default::default();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Default::default();
    };
    let list = |key: &str| -> Vec<String> {
        value[key]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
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
        let Some(path) = factory_prefs_path() else {
            return;
        };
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
        let _ = std::thread::Builder::new()
            .name("rusty-content-index".into())
            .spawn(move || {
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

    pub(super) fn poll(&mut self) -> bool {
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

    pub(super) fn remember(&mut self, id: &str) {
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
        let key = format!(
            "{query}|{:?}|{:?}|{:?}|{:?}|{}",
            self.kind,
            self.licence,
            self.family,
            self.pack,
            self.favourites.len() + self.recent.len() * 1000
        );
        if key == self.rows_key {
            return;
        }
        self.rows_key = key;
        self.rows.clear();
        let Some(library) = self.library.clone() else {
            return;
        };
        let words: Vec<&str> = query.split_whitespace().collect();
        let matches = |text: &str| {
            let text = text.to_lowercase();
            words.iter().all(|word| text.contains(word))
        };
        for (p, pack) in library.packs.iter().enumerate() {
            let m = &pack.manifest;
            if self.pack.as_ref().is_some_and(|id| id != &m.id)
                || !self.licence.accepts(&m.license.id)
            {
                continue;
            }
            let pack_text = format!("{} {} {}", m.name, m.category, m.publisher);
            if self.kind == FactoryKind::Real {
                let catalogue = RecordedCatalogue::embedded();
                for (i, inst) in m.instruments.iter().enumerate() {
                    let Some(patch) = catalogue
                        .get(&m.id, &inst.sfz)
                        .filter(|patch| patch.accepted)
                    else {
                        continue;
                    };
                    if self.family.as_ref().is_none_or(|f| f == &patch.family)
                        && matches(&format!(
                            "{} {} {} {pack_text}",
                            inst.name,
                            patch.patch_name,
                            family_label(&patch.family)
                        ))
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
        if !matches!(
            self.kind,
            FactoryKind::Instruments | FactoryKind::Kits | FactoryKind::Real
        ) {
            for (p, pack) in library.packs.iter().enumerate() {
                let m = &pack.manifest;
                if self.pack.as_ref().is_some_and(|id| id != &m.id)
                    || !self.licence.accepts(&m.license.id)
                {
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
                            || matches(&format!(
                                "{} {} {} {} {}",
                                asset.name,
                                asset.family,
                                asset.tags.join(" "),
                                asset.path,
                                m.name
                            )))
                    {
                        self.rows.push(FactoryRow::Sound(p as u16, a as u32));
                    }
                }
            }
            if self.kind == FactoryKind::Recent {
                let order: HashMap<&str, usize> = self
                    .recent
                    .iter()
                    .enumerate()
                    .map(|(i, id)| (id.as_str(), i))
                    .collect();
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
pub(super) enum GeneratedPreviewState {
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
                rack.pads
                    .iter()
                    .filter_map(|p| p.sample.as_ref())
                    .for_each(|s| add(&mut used, s));
            }
            if let Some(sample) = instrument.sampler.as_ref().and_then(|s| s.sample.as_ref()) {
                add(&mut used, sample);
            }
            if let Some(sfz) = instrument
                .multisampler
                .as_ref()
                .and_then(|m| m.sfz.as_ref())
            {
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
                out.push_str(&format!(
                    "- {} ({} file{}). {}\n",
                    m.name,
                    count,
                    if count == 1 { "" } else { "s" },
                    m.attribution
                ));
                if !m.license.attribution_required {
                    out.push_str("  (public domain dedication; credit is voluntary.)\n");
                }
            }
            None => out.push_str(&format!(
                "- {id} ({count} files): pack not installed, credit unknown.\n"
            )),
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
    /// Stop saying that a preview plays once it has ended. Any other message is
    /// newer than the preview and stays.
    fn report_preview_end(&mut self) {
        let previewer = &self.factory.previewer;
        if previewer.is_active() {
            return;
        }
        if previewer.guided_playback {
            self.report_mastering_assist_preview_end();
            return;
        }
        let playing = previewer
            .track()
            .and_then(|track| track.presentation.as_ref())
            .is_some_and(|presentation| presentation.playing_status == self.status);
        if playing {
            self.status = "preview ended".into();
        } else if self.status == AUDITIONING_SAMPLE {
            // A lost output ends a sample too, and nothing else reports it.
            self.status = match &previewer.error {
                Some(error) => format!("sample selected · preview unavailable: {error}"),
                None => "sample selected · drag it onto an audio track or pad to place it".into(),
            };
        }
    }

    pub(super) fn poll_factory(&mut self, ctx: &egui::Context) {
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
            repaint::poll(ctx, Duration::from_millis(50));
        }
        let library_sample = self
            .factory
            .previewer
            .loading
            .as_ref()
            .is_some_and(|(path, _)| {
                self.library_selected.as_deref()
                    == Some(format!("sample:{}", path.display()).as_str())
            });
        let resolved_fallback = self.poll_preview_fallback();
        let preview_busy = self.factory.previewer.poll();
        if let Some((Some(presentation), outcome)) = self.factory.previewer.take_completion() {
            self.status = match outcome {
                Ok(()) => presentation.playing_status,
                Err(error) => format!("{}: {error}", presentation.failure_prefix),
            };
        }
        if resolved_fallback || preview_busy || self.factory.previewer.is_resolving_raw() {
            repaint::motion(ctx);
        }
        self.poll_pad_swap(ctx);
        self.poll_os_drop_route(ctx);
        if self.poll_import_tempo() {
            repaint::poll(ctx, Duration::from_millis(100));
        }
        if library_sample && self.factory.previewer.loading.is_none() {
            self.status = if let Some(error) = &self.factory.previewer.error {
                format!("sample selected · preview unavailable: {error}")
            } else {
                AUDITIONING_SAMPLE.into()
            };
        }
        self.report_preview_end();
        let used = project_multisamplers(&self.project);
        for sfz in &used {
            self.multi_samples.request(sfz);
        }
        let (loaded, busy) = self.multi_samples.poll();
        if loaded {
            self.soundfont_rebuild_pending = true;
        }
        if busy {
            repaint::poll(ctx, Duration::from_millis(60));
        }
        if !busy && self.multi_samples.slots.len() > used.len() {
            self.multi_samples.retain(&used);
        }
    }

    /// Load a factory multisample instrument on the selected MIDI track, or a
    /// new one.
    pub(super) fn load_factory_instrument(
        &mut self,
        target: Option<u64>,
        pack: &str,
        sfz: &str,
        name: &str,
    ) {
        if self.audio_take_active() {
            self.status = "finish the take before changing devices".into();
            return;
        }
        let track_id = match target.filter(|id| {
            self.project
                .tracks
                .iter()
                .any(|t| t.id == *id && t.kind == TrackKind::Midi)
        }) {
            Some(id) => id,
            None => {
                self.add_midi_track();
                let Some(id) = self.selected_track else {
                    return;
                };
                id
            }
        };
        let state = MultiSamplerState {
            sfz: Some(SampleRef::Content {
                pack: pack.into(),
                path: sfz.into(),
            }),
            name: name.to_string(),
            gain: recorded_gain::initial_gain(pack, sfz),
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
    pub(super) fn load_factory_kit(
        &mut self,
        target: Option<u64>,
        pack: &str,
        kit: &daw_core::content::KitDef,
    ) -> bool {
        let target = target.filter(|id| {
            self.project
                .tracks
                .iter()
                .any(|t| t.id == *id && t.kind == TrackKind::Midi)
        });
        if let Some(track_id) = target
            && !self.can_assign_flat_instrument(track_id)
        {
            return false;
        }
        if self.audio_take_active() {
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
        let Some(track_id) = self.selected_track else {
            return false;
        };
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

    pub(super) fn preview_tempo_request_for(
        &self,
        hint: PreviewSoundHint,
    ) -> Option<TempoMatchRequest> {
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
        match (result, generated) {
            // The manifest's Ogg may have arrived since the initial click.
            (
                RawFallbackResult::Audio(_) | RawFallbackResult::MissingSource(_),
                GeneratedPreviewState::Ready(path),
            ) => {
                let tempo_match = self.preview_tempo_request_for(hint);
                self.start_presented_preview(
                    path,
                    None,
                    &id,
                    &name,
                    tempo_match,
                    hint,
                    generated_preview_presentation(&name),
                );
            }
            (RawFallbackResult::Audio(audio), generated) => {
                self.play_validated_raw_fallback(
                    &id,
                    &name,
                    &audio,
                    hint,
                    &generated,
                    manifest_error.as_deref(),
                );
            }
            (RawFallbackResult::MissingSource(path), generated) => {
                self.report_raw_fallback_failure(
                    &name,
                    &generated,
                    manifest_error.as_deref(),
                    format!("source file is missing: {}", path.display()),
                    true,
                );
            }
            (RawFallbackResult::Error(message), generated) => {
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
        fallback_pack_root: Option<PathBuf>,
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
                let Some(source_pack_root) = fallback_pack_root else {
                    self.factory.previewer.forget_for_library_request();
                    self.status = format!("{name}: raw preview failed: content pack unavailable");
                    self.factory.previewer.error = Some(self.status.clone());
                    return;
                };
                self.start_presented_preview(
                    path,
                    Some(source_pack_root),
                    id,
                    name,
                    tempo_match,
                    hint,
                    presentation,
                );
            } else {
                self.factory.previewer.forget_for_library_request();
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
        self.factory.previewer.forget_for_library_request();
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
    pub(super) fn start_native_preview(&mut self, kind: daw_engine::NativeKind, preset: usize) {
        let Some(preset) = kind.presets().get(preset) else {
            return;
        };
        let id = native_preset_id(kind.bank(), preset.name);
        let name = format!("{} · {}", kind.code(), preset.name);
        self.start_factory_preview_with(
            &id,
            &name,
            None,
            None,
            PreviewSoundHint {
                loop_kind: Some(true),
                bpm: None,
            },
        );
    }

    /// Space on a selected built-in preset (including while the project is
    /// playing) toggles its cue preview. The cue stream is independent of the
    /// transport, so playback never stops to audition a preset.
    pub(super) fn toggle_native_preview(
        &mut self,
        kind: daw_engine::NativeKind,
        preset: usize,
    ) -> bool {
        let Some(preset_ref) = kind.presets().get(preset) else {
            return false;
        };
        let id = native_preset_id(kind.bank(), preset_ref.name);
        if self.factory.previewer.is_active()
            && self
                .factory
                .previewer
                .track()
                .is_some_and(|track| track.id == id)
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
    pub(super) fn factory_preview_player(&mut self, ui: &mut egui::Ui) {
        let Some(track) = self.factory.previewer.track().cloned() else {
            return;
        };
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
                            self.status = "preview stopped".into();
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
    pub(super) fn factory_browser(&mut self, ui: &mut egui::Ui, query: &str) {
        let Some(library) = self.factory.library.clone() else {
            eg_empty_state(ui, EgGlyph::Crate, "reading the factory library…", None);
            return;
        };
        if library.packs.is_empty() {
            eg_group_row(ui, "factory", Some(0));
            eg_empty_state(
                ui,
                EgGlyph::Crate,
                "the crate is empty. install the factory packs to fill it.",
                None,
            );
            ui.label(
                egui::RichText::new(format!(
                    "tools/content/rusty_content.py build --tier core  →  {}",
                    library.root.display()
                ))
                .font(eg_mono(9.5))
                .color(EG_ASH),
            );
            return;
        }
        // ---- filter keys
        let key = |ui: &mut egui::Ui, label: &str, on: bool, hint: &str| {
            eg_key(
                ui,
                ("factory-filter", label),
                Vec2::new(0.0_f32.max(label.len() as f32 * 7.0 + 14.0), 20.0),
                label,
                on,
                EgKeyStyle::Toggle,
            )
            .on_hover_text(hint)
            .clicked()
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
            for (kind, label, hint) in [
                (
                    FactoryKind::Real,
                    "REAL",
                    "recorded acoustic and electric instruments that passed the catalogue audit.",
                ),
                (
                    FactoryKind::All,
                    "ALL",
                    "everything in the factory library.",
                ),
                (
                    FactoryKind::Instruments,
                    "INSTR",
                    "playable multisampled instruments (MULTI-SAMPLER).",
                ),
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
                (
                    FactoryLicence::By,
                    "CC BY",
                    "free to use; credit the author when you share your work.",
                ),
                (
                    FactoryLicence::BySa,
                    "CC BY-SA",
                    "credit the author; modified copies of the recordings must stay cc by-sa.",
                ),
            ] {
                if key(ui, label, self.factory.licence == licence, hint) {
                    self.factory.licence = licence;
                }
            }
        });
        ui.horizontal(|ui| {
            let packs = library
                .packs
                .iter()
                .map(|p| (p.manifest.id.clone(), p.manifest.name.clone()));
            let current = self
                .factory
                .pack
                .as_ref()
                .and_then(|id| library.pack(id))
                .map_or("all packs".to_string(), |p| p.manifest.name.clone());
            egui::ComboBox::from_id_salt("factory_pack")
                .selected_text(current)
                .width(ui.available_width() * 0.55)
                .show_ui(ui, |ui| {
                    eg_menu_body(ui);
                    ui.selectable_value(&mut self.factory.pack, None, "all packs");
                    for (id, name) in packs {
                        ui.selectable_value(&mut self.factory.pack, Some(id), name);
                    }
                });
            let mut families: BTreeSet<String> = BTreeSet::new();
            if self.factory.kind == FactoryKind::Real {
                families.extend(
                    RecordedCatalogue::embedded()
                        .families_present()
                        .into_iter()
                        .map(String::from),
                );
            } else {
                for pack in &library.packs {
                    families.extend(pack.manifest.instruments.iter().map(|i| i.family.clone()));
                    families.extend(
                        pack.assets
                            .iter()
                            .filter(|a| a.kind != "zone")
                            .map(|a| a.family.clone()),
                    );
                }
            }
            egui::ComboBox::from_id_salt("factory_family")
                .selected_text(
                    self.factory
                        .family
                        .as_deref()
                        .map_or("all families".to_string(), family_label),
                )
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    eg_menu_body(ui);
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
        eg_group_row(
            ui,
            &format!("factory · {} packs", library.packs.len()),
            Some(rows.len()),
        );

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
            FactoryRow::Kit(_, k) => Some(LibraryItem::FactoryKit(
                pack.manifest.id.clone(),
                k as usize,
            )),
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
        let Some(library) = self.factory.library.as_ref() else {
            return String::new();
        };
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
                        pack.dir.canonicalize().ok(),
                        PreviewSoundHint {
                            loop_kind: Some(asset.kind == "loop"),
                            bpm: asset.bpm.map(f64::from),
                        },
                    ))
                });
                let Some((id, name, fallback, pack_root, hint)) = prepared else {
                    return;
                };
                self.start_factory_preview_with(&id, &name, fallback, pack_root, hint);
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
                    self.factory.previewer.forget_for_library_request();
                    self.factory.previewer.error = Some(format!(
                        "{name} is not an accepted recorded patch: {reason}"
                    ));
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
                match self.factory.previewer.start_raw_fallback(
                    library,
                    RawFallbackTarget::Instrument {
                        pack: pack_index,
                        index: i as usize,
                    },
                    id,
                    name.trim().to_string(),
                    hint,
                ) {
                    Ok(()) => {
                        self.status = format!("resolving raw source for {}", name.trim());
                    }
                    Err(error) => {
                        self.status =
                            format!("{}: raw preview lookup failed: {error}", name.trim());
                    }
                }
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
                match self.factory.previewer.start_raw_fallback(
                    library,
                    RawFallbackTarget::Kit {
                        pack: pack_index,
                        index: k as usize,
                    },
                    id,
                    name.clone(),
                    hint,
                ) {
                    Ok(()) => self.status = format!("resolving raw source for {name}"),
                    Err(error) => {
                        self.status = format!("{name}: raw preview lookup failed: {error}");
                    }
                }
            }
        }
    }

    /// Space in a focused Factory section toggles the selected row's preview.
    pub(super) fn toggle_factory_row_preview(&mut self, row: FactoryRow) -> bool {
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
            && self
                .factory
                .previewer
                .track()
                .is_some_and(|track| track.id == id))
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
    pub(super) fn factory_keyboard(
        &mut self,
        ctx: &egui::Context,
        down: bool,
        up: bool,
        enter: bool,
        space: bool,
    ) {
        let rows = self.factory.rows.clone();
        if rows.is_empty() {
            if space {
                if self.playing {
                    self.stop_playback();
                } else {
                    self.start_playback();
                }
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
                    if self.playing {
                        self.stop_playback();
                    } else {
                        self.start_playback();
                    }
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
                ui.label(
                    egui::RichText::new(format!(
                        "{} sounds · index {:.0} ms",
                        library.asset_count(),
                        self.factory.index_ms
                    ))
                    .size(10.0)
                    .color(STUDIO_DIM),
                );
            });
            return;
        };
        if !matches!(row, FactoryRow::Instrument(p, _) | FactoryRow::Kit(p, _) | FactoryRow::Sound(p, _) if (p as usize) < library.packs.len())
        {
            self.factory.selected = None;
            return;
        }
        let pack = row_pack(library, row);
        let m = &pack.manifest;
        let frame = egui::Frame::new()
            .fill(EG_CARBON)
            .stroke(Stroke::new(1.0_f32, EG_LINE2))
            .inner_margin(egui::Margin::same(8))
            .corner_radius(3.0);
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
                        pack.dir.canonicalize().ok(),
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
    pub(super) fn factory_credits_window(&mut self, ctx: &egui::Context) {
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

    pub(super) fn draw_multisampler_device(&mut self, ui: &mut egui::Ui, track_id: u64) {
        let Some(state) = self
            .project
            .tracks
            .iter()
            .find(|t| t.id == track_id)
            .and_then(|t| t.instrument.as_ref())
            .and_then(|i| i.multisampler.clone())
        else {
            return;
        };
        let mut edited = state.clone();
        let status = state.sfz.as_ref().map(|sfz| self.multi_samples.status(sfz));
        let handle = self
            .instrument_key(track_id)
            .and_then(|key| self.instrument_handles.multi(&key));
        let voices = handle.map_or(0, |h| h.active_voices.load(Ordering::Relaxed));
        if voices > 0 || matches!(status, Some(MultiStatus::Loading(..))) {
            repaint::poll(ui.ctx(), Duration::from_millis(60));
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
            if let Some(instrument) = self
                .project
                .track_mut(track_id)
                .and_then(|t| t.instrument.as_mut())
            {
                instrument.multisampler = Some(edited);
            }
            self.dirty = true;
        }
    }
}

/// Build the MULTI-SAMPLER source for a graph node (studio_instrument_sources.rs).
pub(super) fn build_multisampler_source(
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
#[path = "studio_factory_tests.rs"]
mod factory_tests;

#[path = "studio_factory_recorded_gain.rs"]
mod recorded_gain;
