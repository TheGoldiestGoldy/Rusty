// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[cfg(test)]
pub(super) type PrepTestGate = Arc<(std::sync::Mutex<(usize, bool)>, std::sync::Condvar)>;
#[cfg(test)]
pub(super) type PrepTestGateSlot = std::sync::Mutex<Option<(PathBuf, usize, PrepTestGate)>>;

#[cfg(test)]
static TEST_MEDIA_PREP_GATE: PrepTestGateSlot = std::sync::Mutex::new(None);
#[cfg(test)]
static TEST_MEDIA_PREP_GATE_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[cfg(test)]
pub(super) static TEST_MEDIA_PREP_WAITING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
#[cfg(test)]
static TEST_WARPED_PREP_GATE: PrepTestGateSlot = std::sync::Mutex::new(None);
#[cfg(test)]
static TEST_WARPED_PREP_GATE_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[cfg(test)]
pub(super) static TEST_WARPED_PREP_WAITING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
#[cfg(test)]
pub(super) static TEST_WARPED_PREP_CALLS: std::sync::Mutex<Vec<PathBuf>> =
    std::sync::Mutex::new(Vec::new());
#[cfg(test)]
pub(super) static TEST_STREAMED_PREP_PLACEMENTS: std::sync::Mutex<Vec<(PathBuf, u64)>> =
    std::sync::Mutex::new(Vec::new());
#[cfg(test)]
pub(super) static TEST_STREAMED_PREP_PLAYHEADS: std::sync::Mutex<Vec<(PathBuf, u64)>> =
    std::sync::Mutex::new(Vec::new());
#[cfg(test)]
static TEST_HOLD_RETIREMENT_FLUSH: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
#[cfg(test)]
static TEST_WAIT_FOR_WARP_READY: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
#[cfg(test)]
static TEST_SNAPSHOT_SESSION_FLAGS: std::sync::Mutex<Vec<bool>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
fn note_test_snapshot_session(session: bool) {
    TEST_SNAPSHOT_SESSION_FLAGS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .push(session);
}

#[cfg(test)]
pub(super) fn snapshot_session_flags() -> Vec<bool> {
    TEST_SNAPSHOT_SESSION_FLAGS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone()
}

#[cfg(test)]
pub(super) fn clear_snapshot_session_flags() {
    TEST_SNAPSHOT_SESSION_FLAGS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();
}

#[cfg(test)]
pub(super) struct HoldRetirementFlushGuard;

#[cfg(test)]
impl HoldRetirementFlushGuard {
    pub(super) fn enable() -> Self {
        TEST_HOLD_RETIREMENT_FLUSH.store(true, Ordering::Release);
        Self
    }
}

#[cfg(test)]
impl Drop for HoldRetirementFlushGuard {
    fn drop(&mut self) {
        TEST_HOLD_RETIREMENT_FLUSH.store(false, Ordering::Release);
    }
}

#[cfg(test)]
pub(super) struct WarpReadyWaitGuard {
    pub(super) previous: Option<PathBuf>,
}

#[cfg(test)]
impl WarpReadyWaitGuard {
    pub(super) fn enable(path: &Path) -> Self {
        let previous = TEST_WAIT_FOR_WARP_READY
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .replace(path.to_path_buf());
        Self { previous }
    }
}

#[cfg(test)]
impl Drop for WarpReadyWaitGuard {
    fn drop(&mut self) {
        *TEST_WAIT_FOR_WARP_READY
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = self.previous.take();
    }
}

#[cfg(test)]
pub(super) struct PrepGateGuard {
    pub(super) media: bool,
    pub(super) previous: Option<(PathBuf, usize, PrepTestGate)>,
    pub(super) gate: PrepTestGate,
    pub(super) _serial: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl PrepGateGuard {
    pub(super) fn media(path: &Path, block_at: usize) -> Self {
        let serial = TEST_MEDIA_PREP_GATE_SERIAL
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let gate: PrepTestGate =
            Arc::new((std::sync::Mutex::new((0, false)), std::sync::Condvar::new()));
        let previous = TEST_MEDIA_PREP_GATE
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .replace((path.to_path_buf(), block_at.max(1), Arc::clone(&gate)));
        Self {
            media: true,
            previous,
            gate,
            _serial: serial,
        }
    }

    pub(super) fn warped(path: &Path) -> Self {
        let serial = TEST_WARPED_PREP_GATE_SERIAL
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let gate: PrepTestGate =
            Arc::new((std::sync::Mutex::new((0, false)), std::sync::Condvar::new()));
        let previous = TEST_WARPED_PREP_GATE
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .replace((path.to_path_buf(), 1, Arc::clone(&gate)));
        Self {
            media: false,
            previous,
            gate,
            _serial: serial,
        }
    }

    pub(super) fn release(&self) {
        let (lock, cvar) = &*self.gate;
        lock.lock().unwrap_or_else(|error| error.into_inner()).1 = true;
        cvar.notify_all();
    }
}

#[cfg(test)]
impl Drop for PrepGateGuard {
    fn drop(&mut self) {
        self.release();
        let slot = if self.media {
            &TEST_MEDIA_PREP_GATE
        } else {
            &TEST_WARPED_PREP_GATE
        };
        *slot.lock().unwrap_or_else(|error| error.into_inner()) = self.previous.take();
        // The released worker clears its flag when it next runs. Until then the
        // next test would take it for its own worker.
        let waiting = if self.media {
            &TEST_MEDIA_PREP_WAITING
        } else {
            &TEST_WARPED_PREP_WAITING
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while waiting.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[cfg(test)]
fn wait_test_prep_gate(
    slot: &PrepTestGateSlot,
    path: &Path,
    waiting: &std::sync::atomic::AtomicBool,
) {
    let gate = {
        let guard = slot.lock().unwrap_or_else(|error| error.into_inner());
        guard
            .as_ref()
            .filter(|(target, _, _)| target == path)
            .map(|(_, block_at, gate)| (*block_at, Arc::clone(gate)))
    };
    let Some((block_at, gate)) = gate else {
        return;
    };
    let (lock, cvar) = &*gate;
    let mut state = lock.lock().unwrap_or_else(|error| error.into_inner());
    state.0 = state.0.saturating_add(1);
    if state.0 != block_at || state.1 {
        return;
    }
    waiting.store(true, std::sync::atomic::Ordering::Release);
    // The test opens the gate. This limit only ends a forgotten wait, so it is
    // far above the time a busy computer needs to reach that point.
    let deadline = Instant::now() + Duration::from_secs(60);
    while !state.1 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let (next, _) = cvar
            .wait_timeout(state, remaining)
            .unwrap_or_else(|error| error.into_inner());
        state = next;
    }
    waiting.store(false, std::sync::atomic::Ordering::Release);
}

#[cfg(test)]
pub(super) fn wait_test_media_prep_gate(path: &Path) {
    wait_test_prep_gate(&TEST_MEDIA_PREP_GATE, path, &TEST_MEDIA_PREP_WAITING);
}

#[cfg(test)]
fn wait_test_warped_prep_gate(path: &Path) {
    wait_test_prep_gate(&TEST_WARPED_PREP_GATE, path, &TEST_WARPED_PREP_WAITING);
}
pub(super) struct LiveWarpClip {
    pub(super) clip: Box<Clip>,
    pub(super) warp: daw_core::WarpSettings,
}

pub(super) enum LiveMediaClip {
    Arrangement {
        id: u64,
        placement: daw_engine::LaneClipPlacement,
        warp: Option<Box<LiveWarpClip>>,
    },
    Session {
        clip: Box<Clip>,
        placement: daw_engine::LaneClipPlacement,
    },
}

#[derive(Default)]
pub(super) struct PreparedLiveMedia {
    pub(super) arrangement: HashMap<u64, daw_engine::StreamedLaneClip>,
    pub(super) session: HashMap<u64, daw_engine::session::SessionVoice>,
    pub(super) warped: HashMap<u64, Result<daw_engine::WarpedLaneClip, String>>,
}

impl PreparedLiveMedia {
    fn account_windows(&self, memory: &mut MediaMemory) {
        for clip in self.arrangement.values() {
            clip.account_windows(memory);
        }
        for clip in self.session.values() {
            clip.account_windows(memory);
        }
    }

    pub(super) fn include(&mut self, other: Self) {
        self.arrangement.extend(other.arrangement);
        self.session.extend(other.session);
        self.warped.extend(other.warped);
    }
}

/// Everything a live graph compilation needs from media, snapshotted on the
/// control thread so blocking demotion and streamed-window preparation can run
/// on a worker thread.
pub(super) struct LiveMediaSnapshot {
    pub(super) sample_rate: u32,
    pub(super) clips: HashMap<AssetId, Vec<LiveMediaClip>>,
    pub(super) assets: HashMap<AssetId, (PathBuf, Arc<AudioAsset>)>,
    media_entries: Vec<(PathBuf, AssetId, bool)>,
    unresolved_clips: HashMap<PathBuf, Vec<LiveMediaClip>>,
    unresolved_frozen: Vec<(PathBuf, u64)>,
    pub(super) budget: usize,
    pub(super) streaming_enabled: bool,
    pub(super) loader: MediaLoader,
    pub(super) transport: Option<(u32, Arc<MediaTransport>)>,
    pub(super) playhead_frame: u64,
    pub(super) loop_start: Option<u64>,
    pub(super) tempo_map: daw_core::TempoMap,
    other_rate_assets: Vec<Arc<AudioAsset>>,
}

impl LiveMediaSnapshot {
    /// Leave out files already known not to decode.
    fn skip(&mut self, failed: &HashMap<PathBuf, String>) {
        self.unresolved_clips
            .retain(|path, _| !failed.contains_key(path));
        self.unresolved_frozen
            .retain(|(path, _)| !failed.contains_key(path));
    }
}

pub(super) struct PreparedLiveMediaWork {
    pub(super) loader: MediaLoader,
    pub(super) prepared: PreparedLiveMedia,
    pub(super) replacements: HashMap<AssetId, Arc<AudioAsset>>,
    pub(super) loaded_media: Vec<(PathBuf, PreparedAudio)>,
    pub(super) created_transport: Option<(u32, Arc<MediaTransport>)>,
    pub(super) clear_other_rate: bool,
}

pub(super) type RetirementJob = Box<dyn FnOnce() + Send + 'static>;

/// Hard bound on retired ownership waiting in or executing on the executor.
pub(super) const MAX_RETIREMENT_JOBS: usize = 64;
/// Per-Studio bound across active publication preparations, deferred
/// retirements and blocking media owners.
pub(super) const STUDIO_MEDIA_OWNERSHIP_LIMIT: usize = 4;

pub(super) struct RetirementState {
    pub(super) queue: std::collections::VecDeque<RetirementJob>,
    /// Bounded jobs retained when executor dispatch/spawn failed; flushed
    /// into `queue` once a worker is available.
    pub(super) pending: std::collections::VecDeque<RetirementJob>,
    pub(super) running: bool,
    pub(super) worker: bool,
}

static RETIREMENT_STATE: Mutex<RetirementState> = Mutex::new(RetirementState {
    queue: std::collections::VecDeque::new(),
    pending: std::collections::VecDeque::new(),
    running: false,
    worker: false,
});
static RETIREMENT_CVAR: std::sync::Condvar = std::sync::Condvar::new();
/// Last-resort owners when a Studio is destroyed while the bounded executor is
/// saturated and a detached cleanup thread cannot be spawned. Drained by later
/// retirement flushes without touching blocking owners on the UI thread.
static ORPHANED_RETIREMENTS: Mutex<std::collections::VecDeque<RetirementJob>> =
    Mutex::new(std::collections::VecDeque::new());

/// Bounds one Studio's outstanding blocking media ownership: active
/// publication jobs, deferred retirements and retired jobs share the limit.
pub(super) struct MediaOwnershipBudget {
    pub(super) used: std::sync::atomic::AtomicUsize,
    pub(super) limit: usize,
}

pub(super) struct MediaOwnershipLease {
    pub(super) budget: Arc<MediaOwnershipBudget>,
}

impl Drop for MediaOwnershipLease {
    fn drop(&mut self) {
        self.budget.used.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Clone)]
pub(super) struct MediaOwnershipPermit {
    _lease: Arc<MediaOwnershipLease>,
}

impl MediaOwnershipBudget {
    pub(super) fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            used: std::sync::atomic::AtomicUsize::new(0),
            limit,
        })
    }

    pub(super) fn try_acquire(self: &Arc<Self>) -> Option<MediaOwnershipPermit> {
        let mut current = self.used.load(Ordering::Acquire);
        loop {
            if current >= self.limit {
                return None;
            }
            match self.used.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(MediaOwnershipPermit {
                        _lease: Arc::new(MediaOwnershipLease {
                            budget: Arc::clone(self),
                        }),
                    });
                }
                Err(observed) => current = observed,
            }
        }
    }

    #[cfg(test)]
    pub(super) fn outstanding(&self) -> usize {
        self.used.load(Ordering::Acquire)
    }
}

#[cfg(test)]
impl MediaOwnershipPermit {
    pub(super) fn shared_owners(&self) -> usize {
        Arc::strong_count(&self._lease)
    }
}

#[cfg(test)]
thread_local! {
    static TEST_FAIL_RETIREMENT_SPAWNS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn retirement_worker_loop() {
    struct WorkerExitGuard;
    impl Drop for WorkerExitGuard {
        fn drop(&mut self) {
            let mut state = RETIREMENT_STATE
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.running = false;
            state.worker = false;
            RETIREMENT_CVAR.notify_all();
        }
    }
    let _exit = WorkerExitGuard;
    loop {
        let job = {
            let mut state = RETIREMENT_STATE
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            loop {
                if let Some(job) = state.queue.pop_front() {
                    state.running = true;
                    break job;
                }
                state = RETIREMENT_CVAR
                    .wait(state)
                    .unwrap_or_else(|error| error.into_inner());
            }
        };
        // A panicking retirement must not strand the worker flag or the
        // remaining queued ownership. The closure's captured owners unwind and
        // release their permits; the worker stays available for later jobs.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
        let mut state = RETIREMENT_STATE
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.running = false;
        RETIREMENT_CVAR.notify_all();
    }
}

#[cfg(test)]
fn retirement_spawn_failure_simulated() -> bool {
    TEST_FAIL_RETIREMENT_SPAWNS.with(|remaining| {
        let count = remaining.get();
        if count > 0 {
            remaining.set(count - 1);
            true
        } else {
            false
        }
    })
}

fn ensure_retirement_worker(state: &mut RetirementState) -> bool {
    if state.worker {
        return true;
    }
    #[cfg(test)]
    if retirement_spawn_failure_simulated() {
        return false;
    }
    if std::thread::Builder::new()
        .name("rustie-media-retire".into())
        .spawn(retirement_worker_loop)
        .is_ok()
    {
        state.worker = true;
        RETIREMENT_CVAR.notify_all();
        true
    } else {
        false
    }
}

/// Retry retirement dispatch after an executor-spawn failure. Jobs stay in
/// the bounded queue until a worker accepts and runs them.
pub(super) fn flush_pending_media_retirements() {
    #[cfg(test)]
    if TEST_HOLD_RETIREMENT_FLUSH.load(Ordering::Acquire) {
        return;
    }
    loop {
        let job = ORPHANED_RETIREMENTS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .pop_front();
        let Some(job) = job else {
            break;
        };
        if let Err(job) = retire_off_ui_job(job) {
            ORPHANED_RETIREMENTS
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push_front(job);
            break;
        }
    }
    let mut state = RETIREMENT_STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if state.worker || (!state.pending.is_empty() || !state.queue.is_empty()) {
        let _ = ensure_retirement_worker(&mut state);
    }
    while let Some(job) = state.pending.pop_front() {
        state.queue.push_back(job);
    }
    RETIREMENT_CVAR.notify_all();
}

impl Drop for Studio {
    fn drop(&mut self) {
        let mut jobs: Vec<RetirementJob> = std::mem::take(&mut self.deferred_retirements);
        if let Some((_, transport)) = self.media_transport.take() {
            jobs.push(Box::new(move || drop(transport)));
        }
        if let Some(job) = self.publication_rebuild_job.take() {
            jobs.push(publication_retirement_job(job));
        }
        if jobs.is_empty() {
            return;
        }
        let mut rejected = Vec::new();
        for job in jobs {
            if let Err(job) = retire_off_ui_job(job) {
                rejected.push(job);
            }
        }
        if rejected.is_empty() {
            return;
        }
        let shared = Arc::new(Mutex::new(rejected));
        let worker_jobs = Arc::clone(&shared);
        let spawned = std::thread::Builder::new()
            .name("rustie-media-retire-drop".into())
            .spawn(move || {
                let jobs = std::mem::take(
                    &mut *worker_jobs
                        .lock()
                        .unwrap_or_else(|error| error.into_inner()),
                );
                for job in jobs {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                }
            });
        if spawned.is_err() {
            let jobs =
                std::mem::take(&mut *shared.lock().unwrap_or_else(|error| error.into_inner()));
            let mut orphaned = ORPHANED_RETIREMENTS
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            for job in jobs {
                if orphaned.len() >= MAX_RETIREMENT_JOBS {
                    // Last resort: never block the UI on a blocking owner and
                    // never grow retention without bound. Both bounded queues
                    // and a detached cleanup thread are already unavailable
                    // (extreme resource exhaustion); the owner is leaked by
                    // design instead of blocking or growing unboundedly. A
                    // later flush drains the bounded orphan queue.
                    std::mem::forget(job);
                } else {
                    orphaned.push_back(job);
                }
            }
        }
    }
}

/// Enqueue a retirement without blocking. Returns ownership to the caller
/// when the bounded executor queue is full so no blocking owner is ever
/// dropped on the UI/audio thread.
pub(super) fn retire_off_ui_job(job: RetirementJob) -> Result<(), RetirementJob> {
    let mut state = RETIREMENT_STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let outstanding = state.queue.len() + state.pending.len() + usize::from(state.running);
    if outstanding >= MAX_RETIREMENT_JOBS {
        return Err(job);
    }
    #[cfg(test)]
    let failed = retirement_spawn_failure_simulated();
    #[cfg(not(test))]
    let failed = false;
    if failed || (!state.worker && !ensure_retirement_worker(&mut state)) {
        state.pending.push_back(job);
    } else {
        state.queue.push_back(job);
        RETIREMENT_CVAR.notify_all();
    }
    Ok(())
}

pub(super) fn retire_off_ui(job: impl FnOnce() + Send + 'static) -> Result<(), RetirementJob> {
    retire_off_ui_job(Box::new(job))
}

/// Dropping a prepared work item can release the last `MediaTransport` owner,
/// whose Drop joins the read-ahead thread (potentially blocked in disk I/O).
/// Transfer ownership to the retirement executor without touching the object
/// on the UI thread.
pub(super) fn retire_media_transport(
    transport: Arc<MediaTransport>,
    ownership: Option<MediaOwnershipPermit>,
) -> Result<(), RetirementJob> {
    retire_off_ui(move || {
        let _ownership = ownership;
        drop(transport);
    })
}

#[cfg(test)]
fn fail_next_retirement_spawns(count: u32) -> u32 {
    TEST_FAIL_RETIREMENT_SPAWNS.with(|remaining| remaining.replace(count))
}

#[cfg(test)]
pub(super) struct RetirementSpawnFailureGuard {
    pub(super) previous: u32,
}

#[cfg(test)]
impl RetirementSpawnFailureGuard {
    pub(super) fn fail(count: u32) -> Self {
        Self {
            previous: fail_next_retirement_spawns(count),
        }
    }
}

#[cfg(test)]
impl Drop for RetirementSpawnFailureGuard {
    fn drop(&mut self) {
        fail_next_retirement_spawns(self.previous);
    }
}

#[cfg(test)]
pub(super) fn pending_retirement_count() -> usize {
    let state = RETIREMENT_STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    state.pending.len()
}

#[cfg(test)]
pub(super) fn outstanding_retirement_count() -> usize {
    let state = RETIREMENT_STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    state.queue.len() + state.pending.len() + usize::from(state.running)
}

#[cfg(test)]
pub(super) fn retirement_running() -> bool {
    RETIREMENT_STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .running
}

#[cfg(test)]
static TEST_FAIL_TRANSPORT_SPAWN_RATE: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);

#[cfg(test)]
pub(super) fn fail_next_media_transport_spawn(sample_rate: u32) {
    TEST_FAIL_TRANSPORT_SPAWN_RATE.store(sample_rate, Ordering::Release);
}

fn ensure_live_transport(
    sample_rate: u32,
    transport: &mut Option<(u32, Arc<MediaTransport>)>,
    created: &mut Option<(u32, Arc<MediaTransport>)>,
) -> Result<Arc<MediaTransport>, String> {
    if transport.as_ref().map(|(rate, _)| *rate) != Some(sample_rate) {
        #[cfg(test)]
        if TEST_FAIL_TRANSPORT_SPAWN_RATE
            .compare_exchange(sample_rate, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return Err("simulated media transport read-ahead thread spawn failure".into());
        }
        let next = Arc::new(
            MediaTransport::try_new(sample_rate)
                .map_err(|error| format!("could not start media read-ahead: {error}"))?,
        );
        *transport = Some((sample_rate, Arc::clone(&next)));
        *created = Some((sample_rate, next));
    }
    Ok(Arc::clone(&transport.as_ref().expect("transport exists").1))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn new_streamed_warped_voice(
    path: &Path,
    placement: daw_engine::LaneClipPlacement,
    asset: &Arc<StreamedAsset>,
    sample_rate: u32,
    params: daw_engine::WarpParams,
    mode: daw_engine::WarpMode,
    playhead_frame: u64,
    map: Option<Arc<daw_engine::WarpPlaybackMap>>,
) -> Result<daw_engine::WarpedLaneClip, String> {
    #[cfg(test)]
    {
        TEST_WARPED_PREP_CALLS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(path.to_path_buf());
        wait_test_warped_prep_gate(path);
    }
    let voice = daw_engine::WarpedLaneClip::new_streamed(
        placement,
        asset,
        sample_rate,
        params,
        mode,
        playhead_frame,
        map,
    )
    .map_err(|error| format!("{}: {error}", path.display()))?;
    #[cfg(test)]
    {
        let wait_ready = TEST_WAIT_FOR_WARP_READY
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_deref()
            .is_some_and(|target| target == path);
        if wait_ready {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !voice.test_ready_for_playback(4096) {
                if Instant::now() >= deadline {
                    return Err(format!("{}: warp voice did not prime", path.display()));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
    Ok(voice)
}

fn prepare_warped_streamed_voice(
    path: &Path,
    warp: &LiveWarpClip,
    placement: daw_engine::LaneClipPlacement,
    asset: &Arc<StreamedAsset>,
    sample_rate: u32,
    tempo_map: &daw_core::TempoMap,
    playhead_frame: u64,
) -> Result<daw_engine::WarpedLaneClip, String> {
    let params = warp_params(
        warp.clip.id,
        &warp.warp,
        tempo_map
            .tempo_at(warp.clip.start)
            .map_or(120.0, |tempo| tempo.bpm()),
    );
    let map = compile_warp_map_in_tempo(
        &warp.warp,
        &warp.clip,
        placement,
        asset.source_frame_count(),
        tempo_map,
        sample_rate,
    )?;
    new_streamed_warped_voice(
        path,
        placement,
        asset,
        sample_rate,
        params,
        daw_engine::WarpMode::Realtime,
        playhead_frame,
        map,
    )
}

#[allow(clippy::too_many_arguments)]
fn prepare_streamed_clips_for(
    path: &Path,
    clips: &[LiveMediaClip],
    asset: &Arc<StreamedAsset>,
    transport: &MediaTransport,
    sample_rate: u32,
    tempo_map: &daw_core::TempoMap,
    playhead_frame: u64,
    loop_start: Option<u64>,
) -> Result<PreparedLiveMedia, String> {
    let mut prepared = PreparedLiveMedia::default();
    if clips.is_empty() {
        return Ok(prepared);
    }
    #[cfg(test)]
    {
        let mut placements = TEST_STREAMED_PREP_PLACEMENTS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for clip in clips {
            if let LiveMediaClip::Arrangement { placement, .. } = clip {
                placements.push((path.to_path_buf(), placement.start_frame));
            }
        }
        drop(placements);
        TEST_STREAMED_PREP_PLAYHEADS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((path.to_path_buf(), playhead_frame));
        wait_test_media_prep_gate(path);
    }
    let error = |error| format!("{}: {error}", path.display());
    for clip in clips {
        match clip {
            LiveMediaClip::Session { clip, placement } => {
                let voice = daw_engine::session::SessionVoice::new(clip)
                    .with_streamed_audio(asset, transport, *placement)
                    .map_err(error)?;
                prepared.session.insert(clip.id, voice);
            }
            LiveMediaClip::Arrangement {
                id,
                placement,
                warp,
            } => {
                let voice = daw_engine::StreamedLaneClip::new(
                    *placement,
                    asset,
                    transport,
                    playhead_frame,
                    loop_start,
                )
                .map_err(error)?;
                prepared.arrangement.insert(*id, voice);
                if let Some(warp) = warp {
                    let warped = prepare_warped_streamed_voice(
                        path,
                        warp,
                        *placement,
                        asset,
                        sample_rate,
                        tempo_map,
                        playhead_frame,
                    )
                    .map_err(|error| format!("{}: {error}", path.display()));
                    prepared.warped.insert(*id, warped);
                }
            }
        }
    }
    Ok(prepared)
}

impl Studio {
    fn tick_to_frame_in(&self, tempo_map: &daw_core::TempoMap, ticks: i64) -> u64 {
        tempo_map
            .sample_frame_at(MusicalTime::from_ticks(ticks.max(0)), self.sample_rate)
            .unwrap_or(0)
    }

    pub(super) fn arrangement_audio_placement(
        &self,
        clip: &Clip,
        audio: &AudioClip,
    ) -> Result<daw_engine::LaneClipPlacement, String> {
        self.arrangement_audio_placement_in_tempo(clip, audio, &self.project.tempo_map)
    }

    pub(super) fn arrangement_audio_placement_in_tempo(
        &self,
        clip: &Clip,
        audio: &AudioClip,
        tempo_map: &daw_core::TempoMap,
    ) -> Result<daw_engine::LaneClipPlacement, String> {
        let start_frame = tempo_map
            .sample_frame_at(clip.start, self.sample_rate)
            .map_err(|error| error.to_string())?
            .saturating_add_signed(audio_placement_offset_frames(audio, self.sample_rate));
        let saved_map = audio.warp.as_ref().and_then(|warp| warp.map.as_ref());
        let musical_end = self.tick_to_frame_in(
            tempo_map,
            clip.start.ticks().saturating_add(clip.duration.ticks()),
        );
        let mut end_frame = musical_end;
        let mut offset = audio.source_offset_frames;
        if saved_map.is_some()
            || audio
                .timing_warp_settings()
                .is_some_and(|warp| warp.follow_tempo)
        {
            // Mapped trims are stored at the map reference rate. Translate the
            // complete mapped window together when the clip has a sample nudge.
            let musical_start = self.tick_to_frame_in(tempo_map, clip.start.ticks());
            end_frame = start_frame.saturating_add(musical_end.saturating_sub(musical_start));
        }
        if let Some(map) = saved_map {
            offset = map
                .tick_to_source(0, self.sample_rate)
                .ok_or("invalid mapped source offset")?;
        }
        Ok(daw_engine::LaneClipPlacement {
            start_frame,
            end_frame,
            source_offset_frames: offset,
            gain: audio.gain,
            fade_in_frames: u64::from(audio.fade_in_ms) * u64::from(self.sample_rate) / 1000,
            fade_out_frames: u64::from(audio.fade_out_ms) * u64::from(self.sample_rate) / 1000,
            // No stored fade keeps the legacy plain sum. Some(0) asks for the
            // whole overlap; a positive value picks a shorter fade ending at
            // the overlap's end.
            crossfade_frames: match audio.crossfade_in_ms {
                None => 0,
                Some(0) => u64::MAX,
                Some(ms) => u64::from(ms) * u64::from(self.sample_rate) / 1000,
            },
            crossfade_curve: audio.crossfade_curve,
            play: daw_engine::ClipPlayback::new(audio.reversed, audio.playback_rate()),
        })
    }

    pub(super) fn session_audio_placement(
        &self,
        clip: &Clip,
        audio: &AudioClip,
    ) -> daw_engine::LaneClipPlacement {
        self.session_audio_placement_in_tempo(clip, audio, &self.project.tempo_map)
    }

    fn session_audio_placement_in_tempo(
        &self,
        clip: &Clip,
        audio: &AudioClip,
        tempo_map: &daw_core::TempoMap,
    ) -> daw_engine::LaneClipPlacement {
        let loop_frames = self
            .tick_to_frame_in(tempo_map, clip.session_loop_ticks())
            .max(1);
        let min_fade = 32.min(loop_frames / 2);
        daw_engine::LaneClipPlacement {
            start_frame: self.playhead_frame,
            end_frame: self.playhead_frame.saturating_add(loop_frames),
            source_offset_frames: audio.source_offset_frames,
            gain: audio.gain,
            fade_in_frames: (u64::from(audio.fade_in_ms) * u64::from(self.sample_rate) / 1000)
                .max(min_fade),
            fade_out_frames: (u64::from(audio.fade_out_ms) * u64::from(self.sample_rate) / 1000)
                .max(min_fade),
            crossfade_frames: 0,
            crossfade_curve: audio.crossfade_curve,
            play: daw_engine::ClipPlayback::new(audio.reversed, audio.playback_rate()),
        }
    }

    pub(super) fn frozen_placement(end_frame: u64) -> daw_engine::LaneClipPlacement {
        daw_engine::LaneClipPlacement {
            start_frame: 0,
            end_frame,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            crossfade_frames: 0,
            crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
            play: daw_engine::ClipPlayback::NORMAL,
        }
    }

    /// Snapshot all pure placement/media inputs on the control thread. No
    /// file reopening, cache locking or streamed window reads happen here.
    pub(super) fn live_media_snapshot(
        &self,
        session: bool,
        tempo_map: &daw_core::TempoMap,
        playhead_frame: u64,
    ) -> Result<LiveMediaSnapshot, String> {
        #[cfg(test)]
        note_test_snapshot_session(session);
        let mut clips = HashMap::<AssetId, Vec<LiveMediaClip>>::new();
        let mut unresolved_clips = HashMap::<PathBuf, Vec<LiveMediaClip>>::new();
        let mut unresolved_frozen = Vec::new();
        for track in &self.project.tracks {
            if !session && let Some(frozen) = &track.frozen {
                let path = self.frozen_media_path(frozen);
                if let Some(media) = self.media.get(&path) {
                    clips
                        .entry(media.asset.id())
                        .or_default()
                        .push(LiveMediaClip::Arrangement {
                            id: track.id,
                            placement: Self::frozen_placement(media.frames()),
                            warp: None,
                        });
                } else {
                    unresolved_frozen.push((path, track.id));
                }
                continue;
            }
            if track.kind != TrackKind::Audio {
                continue;
            }
            for clip in track.playback_clips(session) {
                if let ClipKind::Audio(audio) = &clip.kind {
                    let item = if session || clip.session_capture.is_some() {
                        LiveMediaClip::Session {
                            clip: Box::new(clip.clone()),
                            placement: self
                                .session_audio_placement_in_tempo(clip, audio, tempo_map),
                        }
                    } else {
                        LiveMediaClip::Arrangement {
                            id: clip.id,
                            placement: self
                                .arrangement_audio_placement_in_tempo(clip, audio, tempo_map)?,
                            warp: audio.stretch_settings().map(|warp| {
                                Box::new(LiveWarpClip {
                                    clip: Box::new(clip.clone()),
                                    warp: warp.clone(),
                                })
                            }),
                        }
                    };
                    if let Some(media) = self.media.get(&audio.source) {
                        clips.entry(media.asset.id()).or_default().push(item);
                    } else {
                        unresolved_clips
                            .entry(audio.source.clone())
                            .or_default()
                            .push(item);
                    }
                }
            }
        }
        let mut assets = HashMap::new();
        let mut media_entries = Vec::with_capacity(self.media.len());
        for (path, media) in &self.media {
            let id = media.asset.id();
            media_entries.push((
                path.clone(),
                id,
                matches!(media.asset.as_ref(), AudioAsset::Resident(_)),
            ));
            assets
                .entry(id)
                .and_modify(|(saved_path, asset): &mut (PathBuf, Arc<AudioAsset>)| {
                    if matches!(asset.as_ref(), AudioAsset::Resident(_))
                        && matches!(media.asset.as_ref(), AudioAsset::Streamed(_))
                    {
                        saved_path.clone_from(path);
                        Arc::clone_from(asset, &media.asset);
                    }
                })
                .or_insert_with(|| (path.clone(), Arc::clone(&media.asset)));
        }
        let loop_start = self
            .project
            .arrangement_loop
            .filter(|range| range.active())
            .map(|range| self.tick_to_frame_in(tempo_map, range.start.ticks()));
        let other_rate_assets = self
            .media_other_rate
            .iter()
            .flat_map(|(_, media)| media.values())
            .map(|media| Arc::clone(&media.asset))
            .collect();
        Ok(LiveMediaSnapshot {
            sample_rate: self.sample_rate,
            clips,
            assets,
            media_entries,
            unresolved_clips,
            unresolved_frozen,
            budget: self.settings.media_budget_bytes(),
            streaming_enabled: self.media_loader.streaming_enabled(),
            loader: self.media_loader.worker_clone(),
            transport: self
                .media_transport
                .as_ref()
                .map(|(rate, transport)| (*rate, Arc::clone(transport))),
            playhead_frame,
            loop_start,
            tempo_map: tempo_map.clone(),
            other_rate_assets,
        })
    }

    /// Perform all potentially blocking demotion, cache-lock and streamed
    /// window preparation for a live graph. Safe to run on a worker thread.
    pub(super) fn prepare_live_media_work(
        snapshot: LiveMediaSnapshot,
    ) -> Result<PreparedLiveMediaWork, String> {
        let LiveMediaSnapshot {
            sample_rate,
            mut clips,
            mut assets,
            mut media_entries,
            mut unresolved_clips,
            unresolved_frozen,
            budget,
            streaming_enabled,
            mut loader,
            mut transport,
            playhead_frame,
            loop_start,
            tempo_map,
            other_rate_assets,
        } = snapshot;
        let mut prepared = PreparedLiveMedia::default();
        let mut loaded_media = Vec::new();
        let mut unresolved_paths: Vec<PathBuf> = unresolved_clips
            .keys()
            .cloned()
            .chain(unresolved_frozen.iter().map(|(path, _)| path.clone()))
            .collect();
        unresolved_paths.sort_unstable();
        unresolved_paths.dedup();
        for path in unresolved_paths {
            #[cfg(test)]
            wait_test_media_prep_gate(&path);
            let Ok(asset) = loader.load(&path, sample_rate) else {
                // Preserve the referenced missing state. Prepared compilation
                // will not try to discover or load it again on the UI thread.
                continue;
            };
            let prepared_audio = PreparedAudio::from_asset(asset);
            let id = prepared_audio.asset.id();
            let frames = prepared_audio.frames();
            let asset_arc = Arc::clone(&prepared_audio.asset);
            let resident = matches!(asset_arc.as_ref(), AudioAsset::Resident(_));
            loaded_media.push((path.clone(), prepared_audio));
            assets
                .entry(id)
                .or_insert_with(|| (path.clone(), Arc::clone(&asset_arc)));
            media_entries.push((path.clone(), id, resident));
            if let Some(mut group) = unresolved_clips.remove(&path) {
                clips.entry(id).or_default().append(&mut group);
            }
            for (_, track_id) in unresolved_frozen
                .iter()
                .filter(|(target, _)| target == &path)
            {
                clips
                    .entry(id)
                    .or_default()
                    .push(LiveMediaClip::Arrangement {
                        id: *track_id,
                        placement: Self::frozen_placement(frames),
                        warp: None,
                    });
            }
        }
        let mut created_transport = None;
        let will_stream = clips
            .keys()
            .any(|id| matches!(assets[id].1.as_ref(), AudioAsset::Streamed(_)));
        if will_stream {
            ensure_live_transport(sample_rate, &mut transport, &mut created_transport)?;
        }
        for (id, clip_group) in &clips {
            let (path, asset) = &assets[id];
            if let AudioAsset::Streamed(asset) = asset.as_ref() {
                let transport =
                    ensure_live_transport(sample_rate, &mut transport, &mut created_transport)?;
                prepared.include(prepare_streamed_clips_for(
                    path,
                    clip_group,
                    asset,
                    &transport,
                    sample_rate,
                    &tempo_map,
                    playhead_frame,
                    loop_start,
                )?);
            }
        }
        if !streaming_enabled {
            return Ok(PreparedLiveMediaWork {
                loader,
                prepared,
                replacements: HashMap::new(),
                loaded_media,
                created_transport,
                clear_other_rate: false,
            });
        }
        let mut memory = Self::candidate_media_memory(&assets, &prepared);
        let mut demotion_error = None;
        let mut replacements = HashMap::new();
        for (_, id, resident) in &media_entries {
            let (_, asset) = &assets[id];
            if *resident && matches!(asset.as_ref(), AudioAsset::Streamed(_)) {
                replacements.insert(*id, Arc::clone(asset));
            }
        }
        if memory.bytes() > budget {
            let mut candidates: Vec<_> = assets
                .iter()
                .filter_map(|(&id, (path, asset))| {
                    if let AudioAsset::Resident(resident) = asset.as_ref()
                        && resident.frames.len() as u64 > u64::from(sample_rate) * 2
                    {
                        return Some((
                            std::cmp::Reverse(resident.frames.len()),
                            path.clone(),
                            id,
                            Arc::clone(resident),
                        ));
                    }
                    None
                })
                .collect();
            // Asset paths break ties deterministically. Clip copies do not
            // change an asset's position in this ordering.
            candidates.sort_unstable_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
            for (_, path, id, resident) in candidates {
                if memory.bytes() <= budget {
                    break;
                }
                let replacement = match loader.demote(&path, &resident) {
                    Ok(replacement) => replacement,
                    Err(error) => {
                        demotion_error =
                            Some(format!("could not stream {}: {error}.", path.display()));
                        continue;
                    }
                };
                let AudioAsset::Streamed(asset) = replacement.as_ref() else {
                    unreachable!("demotion produces a disk asset")
                };
                let extra = if let Some(clip_group) = clips.get(&id) {
                    let transport =
                        ensure_live_transport(sample_rate, &mut transport, &mut created_transport)?;
                    prepare_streamed_clips_for(
                        &path,
                        clip_group,
                        asset,
                        &transport,
                        sample_rate,
                        &tempo_map,
                        playhead_frame,
                        loop_start,
                    )?
                } else {
                    PreparedLiveMedia::default()
                };
                let old = assets
                    .insert(id, (path.clone(), Arc::clone(&replacement)))
                    .expect("resident candidate exists");
                let mut next = Self::candidate_media_memory(&assets, &prepared);
                extra.account_windows(&mut next);
                if next.bytes() < memory.bytes() {
                    replacements.insert(id, replacement);
                    memory = next;
                    prepared.include(extra);
                } else {
                    assets.insert(id, old);
                }
            }
        }
        if memory.bytes() > budget {
            let budget_error = format!(
                "prepared audio needs {:.1} MB. raise the media budget in settings > audio ({} MB).",
                memory.bytes() as f64 / (1024.0 * 1024.0),
                budget / (1024 * 1024)
            );
            return Err(demotion_error.map_or_else(
                || budget_error.clone(),
                |error| format!("{budget_error} {error}"),
            ));
        }
        let mut clear_other_rate = false;
        if !other_rate_assets.is_empty() {
            let mut other = memory;
            for asset in &other_rate_assets {
                other.include_asset(asset);
            }
            clear_other_rate = other.bytes() > budget;
        }
        Ok(PreparedLiveMediaWork {
            loader,
            prepared,
            replacements,
            loaded_media,
            created_transport,
            clear_other_rate,
        })
    }

    /// Retry deferred retirements first; they already hold Studio ownership
    /// permits and never block the UI thread when dispatched.
    pub(super) fn flush_deferred_retirements(&mut self) {
        if self.deferred_retirements.is_empty() {
            return;
        }
        let mut remaining = Vec::with_capacity(self.deferred_retirements.len());
        for job in self.deferred_retirements.drain(..) {
            if let Err(job) = retire_off_ui_job(job) {
                remaining.push(job);
            }
        }
        self.deferred_retirements = remaining;
    }

    /// Retain a retirement when the bounded executor queue is saturated.
    /// Callers hold a Studio ownership permit, so this list is bounded by
    /// `STUDIO_MEDIA_OWNERSHIP_LIMIT` in production.
    pub(super) fn defer_retirement_job(&mut self, job: RetirementJob) {
        match retire_off_ui_job(job) {
            Ok(()) => {}
            Err(job) => {
                debug_assert!(
                    self.deferred_retirements.len() < STUDIO_MEDIA_OWNERSHIP_LIMIT * 2,
                    "deferred retirement list exceeded its ownership bound"
                );
                self.deferred_retirements.push(job);
            }
        }
    }

    /// Install a worker-prepared live-media result on the control thread.
    pub(super) fn apply_prepared_live_media(
        &mut self,
        work: PreparedLiveMediaWork,
        ownership: MediaOwnershipPermit,
    ) -> PreparedLiveMedia {
        let PreparedLiveMediaWork {
            loader,
            prepared,
            replacements,
            loaded_media,
            created_transport,
            clear_other_rate,
        } = work;
        self.media_loader.merge_worker(loader);
        if let Some((rate, transport)) = created_transport {
            if let Some((old_rate, old)) = self.media_transport.take()
                && (old_rate != rate || !Arc::ptr_eq(&old, &transport))
            {
                self.defer_retirement_job(Box::new(move || {
                    let _ownership = ownership;
                    drop(old);
                }));
            }
            self.media_transport = Some((rate, transport));
        }
        let prepared_replacements: HashMap<AssetId, PreparedAudio> = replacements
            .iter()
            .map(|(id, asset)| (*id, Self::prepare_audio_asset(Arc::clone(asset))))
            .collect();
        for asset in replacements.values() {
            self.media_loader.remember_demotion(asset);
        }
        for media in self.media.values_mut() {
            if let Some(replacement) = prepared_replacements.get(&media.asset.id()) {
                *media = replacement.clone();
            }
        }
        for (path, prepared_audio) in loaded_media {
            let prepared_audio = prepared_replacements
                .get(&prepared_audio.asset.id())
                .cloned()
                .unwrap_or(prepared_audio);
            self.commit_prepared_media(&path, prepared_audio);
        }
        if clear_other_rate {
            self.media_other_rate = None;
        }
        prepared
    }

    /// Prepare the current live graph's media synchronously. Publication uses
    /// `live_media_snapshot` + `prepare_live_media_work` on a worker instead.
    pub(super) fn prepare_live_media(
        &mut self,
        session: bool,
    ) -> Result<PreparedLiveMedia, String> {
        // Synchronous replacements retire the previous read-ahead transport
        // too, so they require the same bounded Studio admission as workers.
        let ownership = self.media_ownership.try_acquire().ok_or_else(|| {
            "audio cleanup is still running; wait and retry playback.".to_string()
        })?;
        let tempo_map = self.project.tempo_map.clone();
        let mut snapshot = self.live_media_snapshot(session, &tempo_map, self.playhead_frame)?;
        snapshot.skip(&self.plugin_starts.decode.failed);
        let work = Self::prepare_live_media_work(snapshot)?;
        Ok(self.apply_prepared_live_media(work, ownership))
    }

    fn candidate_media_memory(
        assets: &HashMap<AssetId, (PathBuf, Arc<AudioAsset>)>,
        voices: &PreparedLiveMedia,
    ) -> MediaMemory {
        let mut memory = MediaMemory::default();
        for (_, asset) in assets.values() {
            memory.include_asset(asset);
        }
        voices.account_windows(&mut memory);
        memory
    }

    pub(super) fn media_retained_bytes(&self) -> std::io::Result<usize> {
        let previous = self
            .media_other_rate
            .iter()
            .flat_map(|(_, media)| media.values());
        let mut resident = MediaMemory::default();
        let mut streamed = std::collections::HashSet::new();
        let mut bytes = 0_usize;
        for media in self.media.values().chain(previous) {
            match media.asset.as_ref() {
                AudioAsset::Resident(_) => resident.include_asset(&media.asset),
                AudioAsset::Streamed(_) if streamed.insert(media.asset.id()) => {
                    bytes = bytes.saturating_add(media.asset.retained_pcm_bytes()?);
                }
                AudioAsset::Streamed(_) => {}
            }
        }
        Ok(bytes.saturating_add(resident.bytes()))
    }

    pub(super) fn settings_media(&mut self, ui: &mut egui::Ui) {
        eg_group_row(ui, "media", None);
        ui.add_space(4.0);
        let recording = self.audio_take_present() || self.midi_take_present();
        let active = self.media_loader.streaming_enabled();
        // Long files stream automatically; only an explicit older
        // preference or a troubleshooting override can change that. Neither
        // is a normal switch, so the page states the active mode instead of
        // offering a toggle.
        let note = streaming_note(
            std::env::var_os("RUSTIE_STREAMING").as_deref(),
            active,
            self.settings.media_streaming,
        );
        let (text, color) = match note {
            StreamingNote::ForcedResident => (
                "RUSTIE_STREAMING=0 forces resident audio for this run.",
                EG_ASH,
            ),
            StreamingNote::LegacyResident => (
                "resident audio from an older setting. run with RUSTIE_STREAMING=1 or remove the media-streaming preference to return to automatic streaming.",
                EG_AMBER,
            ),
            StreamingNote::ForcedStreaming => (
                "RUSTIE_STREAMING=1 streams this run; the older resident preference is still saved.",
                EG_ASH,
            ),
            StreamingNote::None => ("", EG_ASH),
        };
        if note != StreamingNote::None {
            ui.label(egui::RichText::new(text).font(eg_mono(9.5)).color(color));
        }
        let mut budget = self.settings.media_budget_mb;
        let budget_response = ui.add_enabled_ui(self.media_loader.streaming_enabled() && !recording, |ui| {
            egui::ComboBox::from_id_salt("settings-media-budget").selected_text(format!("{budget} MB"))
                .show_ui(ui, |ui| { eg_menu_body(ui); for mb in MEDIA_BUDGET_MB { ui.selectable_value(&mut budget, mb, format!("{mb} MB")); } })
                .response.help("MEDIA BUDGET", "limit shared resident pcm and prepared heads at the next live graph compilation. read-ahead rings are separate.")
        }).inner;
        self.settings_anchor(ui, "media budget", budget_response.rect);
        if budget != self.settings.media_budget_mb {
            match self
                .settings
                .save("media-budget-mb", &format!("{budget}\n"))
            {
                Ok(()) => self.settings.media_budget_mb = budget,
                Err(error) => self.error = Some(error),
            }
        }
        let usage = self.media_retained_bytes().map_or_else(
            |_| "audio ram unavailable".into(),
            |bytes| {
                let mb = bytes as f64 / (1024.0 * 1024.0);
                if self.media_loader.streaming_enabled() {
                    format!(
                        "audio ram {mb:.1} MB / {} MB",
                        self.settings.media_budget_mb
                    )
                } else {
                    format!("audio ram {mb:.1} MB")
                }
            },
        );
        let ram = ui.label(egui::RichText::new(usage).font(eg_mono(11.0)))
            .help("AUDIO RAM", "unique resident pcm and prepared streaming windows. read-ahead rings, effects and offline renders are separate.");
        self.settings_anchor(ui, "audio ram", ram.rect);
    }
}

/// What the media section says about the active streaming mode. `active`
/// is the loader's actual choice, never the saved preference alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StreamingNote {
    ForcedResident,
    LegacyResident,
    ForcedStreaming,
    None,
}

pub(super) fn streaming_note(
    override_value: Option<&std::ffi::OsStr>,
    active: bool,
    saved_automatic: bool,
) -> StreamingNote {
    match override_value {
        Some(value) if value == "0" => StreamingNote::ForcedResident,
        Some(value) if value == "1" && !saved_automatic => StreamingNote::ForcedStreaming,
        _ if !active => StreamingNote::LegacyResident,
        _ => StreamingNote::None,
    }
}

#[derive(Clone)]
pub(super) struct CachedPeaks {
    pub(super) bucket_frames: u64,
    first_bucket: u64,
    pub(super) peaks: Arc<[f32]>,
}

impl CachedPeaks {
    pub(super) fn amplitude(&self, first: u64, last: u64) -> f32 {
        let start = (first / self.bucket_frames).saturating_sub(self.first_bucket) as usize;
        let end = (last / self.bucket_frames)
            .saturating_sub(self.first_bucket)
            .saturating_add(1) as usize;
        self.peaks
            .get(start..end.min(self.peaks.len()))
            .unwrap_or_default()
            .iter()
            .copied()
            .fold(0.0, f32::max)
    }
}

impl PreparedAudio {
    /// Choose a mip for the visible source interval. Cache a bounded padded
    /// window so a small scroll or an unchanged repaint reuses the same read.
    pub(super) fn waveform_peaks(
        &self,
        first: u64,
        last: u64,
        columns: usize,
    ) -> Option<CachedPeaks> {
        let (first, last) = (first.min(last), first.max(last));
        let frames_per_column = last
            .saturating_sub(first)
            .saturating_add(1)
            .div_ceil(columns.max(1) as u64);
        let AudioAsset::Streamed(asset) = self.asset.as_ref() else {
            return Some(CachedPeaks {
                bucket_frames: (self.frames() / 1200).max(1),
                first_bucket: 0,
                peaks: Arc::clone(&self.peaks),
            });
        };
        let file = asset.peaks();
        let level = (0..file.level_count())
            .rev()
            .find(|&level| {
                file.frames_per_bucket(level)
                    .is_some_and(|span| span <= frames_per_column)
            })
            .unwrap_or(0);
        let bucket_frames = file.frames_per_bucket(level)?;
        let first_bucket = first / bucket_frames;
        let last_bucket = last / bucket_frames;
        let mut windows = self.peak_windows.borrow_mut();
        if let Some(index) = windows.iter().position(|window| {
            window.bucket_frames == bucket_frames
                && window.first_bucket <= first_bucket
                && last_bucket < window.first_bucket + window.peaks.len() as u64
        }) {
            let window = windows.remove(index);
            windows.push(window.clone());
            return Some(window);
        }
        const ALIGN: u64 = 64;
        const WINDOWS: usize = 8;
        let start = first_bucket / ALIGN * ALIGN;
        let end = last_bucket
            .saturating_add(1)
            .div_ceil(ALIGN)
            .saturating_mul(ALIGN)
            .min(file.peak_count(level)?);
        let mut peaks = vec![Peak::default(); usize::try_from(end.saturating_sub(start)).ok()?];
        let read = file.read(level, start, &mut peaks).ok()?;
        let window = CachedPeaks {
            bucket_frames,
            first_bucket: start,
            peaks: peaks[..read].iter().map(peak_amplitude).collect(),
        };
        if windows.len() == WINDOWS {
            windows.remove(0);
        }
        windows.push(window.clone());
        Some(window)
    }
}

fn peak_amplitude(peak: &Peak) -> f32 {
    peak.left_min
        .abs()
        .max(peak.left_max.abs())
        .max(peak.right_min.abs())
        .max(peak.right_max.abs())
}

/// Visible source columns, including source offset, reverse and varispeed.
/// Both views draw from the same resident overview or streamed pyramid.
pub(super) fn clip_waveform_columns(
    media: &PreparedAudio,
    audio: &AudioClip,
    visible: std::ops::Range<f32>,
    clip_x: f32,
    frames_per_pixel: f64,
    length_frames: u64,
) -> Vec<(f32, f32)> {
    let width = visible.end - visible.start;
    if media.frames() == 0 || !width.is_finite() || width <= 0.0 {
        return Vec::new();
    }
    let columns = ((width / WAVEFORM_COLUMN_PX) as usize).clamp(1, MAX_WAVEFORM_COLUMNS);
    let step = width / columns as f32;
    let span = (f64::from(step) * frames_per_pixel * audio.playback_rate()).ceil() as u64;
    let ranges: Vec<_> = (0..columns)
        .filter_map(|column| {
            let x = visible.start + column as f32 * step;
            let start = audio_clip_preview_source_frame(
                audio,
                x,
                clip_x,
                frames_per_pixel,
                length_frames,
                media.frames(),
            )?;
            Some((x, column_source_range(audio, start, span, media.frames())))
        })
        .collect();
    peak_columns(media, ranges)
}

/// Screen distance between waveform columns, and the most one clip draws.
const WAVEFORM_COLUMN_PX: f32 = 3.0;
const MAX_WAVEFORM_COLUMNS: usize = 2048;

pub(super) struct WaveformViewport {
    pub(super) visible: std::ops::Range<f32>,
    pub(super) clip_x: f32,
    pub(super) frames_per_pixel: f64,
    pub(super) length_frames: u64,
}

/// Waveform columns for one Arrangement audio clip. `clip_span` is the
/// clip's painted rectangle and `view` the part of the screen that can show
/// it; `viewport.visible` is ignored in favour of the two.
#[allow(clippy::too_many_arguments)]
pub(super) fn arrangement_waveform_columns(
    media: &PreparedAudio,
    clip: &Clip,
    audio: &AudioClip,
    tempo_map: &daw_core::TempoMap,
    sample_rate: u32,
    frames_per_tick: f64,
    clip_span: std::ops::Range<f32>,
    view: std::ops::Range<f32>,
    viewport: WaveformViewport,
) -> Vec<(f32, f32)> {
    let WaveformViewport {
        clip_x,
        frames_per_pixel,
        length_frames,
        ..
    } = viewport;
    // Only the part on screen is summarised: spreading the columns over a
    // long clip left a few isolated ticks in view. The first column snaps to a
    // grid fixed to the clip to limit shimmer while scrolling.
    let left = clip_span.start.max(view.start);
    let right = clip_span.end.min(view.end);
    if !(left < right && left.is_finite() && right.is_finite()) {
        return Vec::new();
    }
    let visible =
        clip_x + ((left - clip_x) / WAVEFORM_COLUMN_PX).floor() * WAVEFORM_COLUMN_PX..right;
    if let Some(capture) = &clip.session_capture {
        // A performed Session clip repeats its own loop and never follows an
        // Arrangement warp map. This mirrors Session replay: each cycle starts
        // on its tempo-mapped boundary, and the first one reads the source from
        // the start unless the take saved the audio that was already sounding.
        let loop_ticks = capture.loop_duration().max(1);
        let phase = capture.phase();
        let clip_start = clip.start.ticks();
        let frame_at = |tick: i64| {
            tempo_map
                .sample_frame_at(MusicalTime::from_ticks(tick.max(0)), sample_rate)
                .ok()
        };
        let opening = capture
            .opening_audio
            .map(|state| state.playback_position(sample_rate));
        let columns = ((visible.end - visible.start) / WAVEFORM_COLUMN_PX) as usize;
        let columns = columns.clamp(1, MAX_WAVEFORM_COLUMNS);
        let step = (visible.end - visible.start) / columns as f32;
        let span = (f64::from(step) * frames_per_pixel * audio.playback_rate()).ceil() as u64;
        let ranges = (0..columns).filter_map(|column| {
            let x = visible.start + column as f32 * step;
            let into_clip = f64::from(x - clip_x) * frames_per_pixel / frames_per_tick;
            if into_clip.is_nan() || into_clip < 0.0 {
                return None;
            }
            let tick = clip_start.saturating_add(into_clip as i64);
            let cycle = (into_clip as i64).saturating_add(phase) / loop_ticks;
            let origin = clip_start
                .saturating_sub(phase)
                .saturating_add(cycle.saturating_mul(loop_ticks));
            // Replay shortens the cycle that was under way at the cue.
            let cycle_frames = frame_at(origin.saturating_add(loop_ticks))?
                .saturating_sub(frame_at(origin.max(clip_start))?)
                .max(1);
            let elapsed = frame_at(tick)?.saturating_sub(frame_at(origin.max(clip_start))?);
            // Only the cycle that was sounding at the cue resumes part way in.
            let (position, length) = match opening {
                Some((position, length)) if origin <= clip_start => {
                    ((position + elapsed) % length, length)
                }
                _ => (elapsed, cycle_frames),
            };
            let start = audio_clip_preview_source_frame(
                audio,
                clip_x + (position as f64 / frames_per_pixel) as f32,
                clip_x,
                frames_per_pixel,
                length,
                media.frames(),
            )?;
            // A column never reads past the wrap into source that is not played.
            let span = span.min(length.saturating_sub(position).max(1));
            Some((x, column_source_range(audio, start, span, media.frames())))
        });
        return peak_columns(media, ranges.collect());
    }
    let resolved_map = if arrangement_warp_supported(audio, media) {
        audio.warp.as_ref().and_then(|warp| {
            resolved_warp_map(
                warp,
                audio.source_offset_frames,
                clip.duration.ticks(),
                sample_rate,
            )
            .ok()
            .flatten()
        })
    } else {
        None
    };
    match resolved_map {
        Some(map) => mapped_clip_waveform_columns(
            media,
            &map,
            clip.start,
            tempo_map,
            sample_rate,
            WaveformViewport {
                visible,
                ..viewport
            },
        ),
        None => clip_waveform_columns(
            media,
            audio,
            visible,
            clip_x,
            frames_per_pixel,
            length_frames,
        ),
    }
}

/// First and last source frame summarised by one waveform column.
fn column_source_range(audio: &AudioClip, start: u64, span: u64, frames: u64) -> (u64, u64) {
    let extent = span.saturating_sub(1);
    if audio.reversed {
        (start.saturating_sub(extent), start)
    } else {
        (start, start.saturating_add(extent).min(frames - 1))
    }
}

/// Peak amplitude for each `(x, (first, last))` column from one cached window.
fn peak_columns(media: &PreparedAudio, ranges: Vec<(f32, (u64, u64))>) -> Vec<(f32, f32)> {
    let Some(first) = ranges.iter().map(|&(_, (first, _))| first).min() else {
        return Vec::new();
    };
    let last = ranges
        .iter()
        .map(|&(_, (_, last))| last)
        .max()
        .unwrap_or(first);
    let window = media.waveform_peaks(first, last, ranges.len());
    ranges
        .iter()
        .map(|&(x, (first, last))| {
            (
                x,
                window
                    .as_ref()
                    .map_or(0.0, |peaks| peaks.amplitude(first, last)),
            )
        })
        .collect()
}

/// Waveform placement for a mapped warp clip. The saved source/tick map and
/// project TempoMap define the same source frame that the render schedule uses.
pub(super) fn mapped_clip_waveform_columns(
    media: &PreparedAudio,
    map: &daw_core::WarpMap,
    clip_start: MusicalTime,
    tempo_map: &daw_core::TempoMap,
    sample_rate: u32,
    viewport: WaveformViewport,
) -> Vec<(f32, f32)> {
    let WaveformViewport {
        visible,
        clip_x,
        frames_per_pixel,
        length_frames,
    } = viewport;
    let width = visible.end - visible.start;
    if media.frames() == 0 || !width.is_finite() || width <= 0.0 || sample_rate == 0 {
        return Vec::new();
    }
    let clip_frame = match tempo_map.sample_frame_at(clip_start, sample_rate) {
        Ok(frame) => frame,
        Err(_) => return Vec::new(),
    };
    let columns = ((width / WAVEFORM_COLUMN_PX) as usize).clamp(1, MAX_WAVEFORM_COLUMNS);
    let step = width / columns as f32;
    let source_at = |x: f32| -> Option<u64> {
        let relative = (f64::from(x - clip_x) * frames_per_pixel).round();
        if !relative.is_finite() || relative < 0.0 || relative > length_frames as f64 {
            return None;
        }
        let frame = clip_frame.checked_add(relative as u64)?;
        let tick = tempo_map.tick_at_frame(frame, sample_rate).ok()?;
        map.tick_to_source(tick.checked_sub(clip_start.ticks())?, sample_rate)
    };
    let ranges: Vec<_> = (0..columns)
        .filter_map(|column| {
            let x = visible.start + column as f32 * step;
            let start = source_at(x)?;
            let end = source_at((x + step).min(visible.end)).unwrap_or(start);
            let first = start.min(end).min(media.frames() - 1);
            let last = start.max(end).min(media.frames() - 1);
            Some((x, first, last))
        })
        .collect();
    let Some(first) = ranges.iter().map(|&(_, first, _)| first).min() else {
        return Vec::new();
    };
    let last = ranges
        .iter()
        .map(|&(_, _, last)| last)
        .max()
        .unwrap_or(first);
    let window = media.waveform_peaks(first, last, ranges.len());
    ranges
        .iter()
        .map(|&(x, first, last)| {
            (
                x,
                window
                    .as_ref()
                    .map_or(0.0, |peaks| peaks.amplitude(first, last)),
            )
        })
        .collect()
}

pub(super) fn arrangement_warp_supported(audio: &AudioClip, prepared: &PreparedAudio) -> bool {
    audio.stretch_settings().is_some()
        || (audio.beats_settings().is_some()
            && matches!(prepared.asset.as_ref(), AudioAsset::Resident(_)))
}

/// True when a requested timing warp cannot render in Arrangement.
pub(super) fn warp_unavailable(media: &HashMap<PathBuf, PreparedAudio>, audio: &AudioClip) -> bool {
    audio.warp_requested()
        && !media
            .get(&audio.source)
            .is_some_and(|prepared| arrangement_warp_supported(audio, prepared))
}
