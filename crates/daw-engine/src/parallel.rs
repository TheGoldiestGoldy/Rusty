// SPDX-License-Identifier: GPL-3.0-or-later
//! Multi-core block rendering.
//!
//! A block renders level by level (see `AudioGraph::levels`): the nodes of one
//! level only read nodes of earlier levels, so they can render on several
//! threads at once. The audio thread publishes a level, renders nodes itself
//! alongside the workers, and waits until every node of the level is done
//! before it starts the next level.
//!
//! The audio thread never allocates, locks or blocks here. Publishing a level
//! is a few atomic stores plus `Thread::unpark` (an atomic swap, and a futex
//! wake only for a worker that is parked).
//!
//! Every thread that helps costs processor time of its own, for waking up and
//! for fetching the audio into another core. A small song is done long before
//! its deadline without help. So playback wakes only as many workers as keep
//! the block well inside its deadline, going by what the last blocks took, and
//! calls the rest when a block turns out to be longer. Offline rendering has
//! no deadline and uses every worker that saves time.
//!
//! Workers spin briefly after a level so the next level of the same callback
//! finds them awake; [`RenderPool::rest`] parks them when the callback is done.
//!
//! A worker that stalls mid-node stalls the audio thread, so workers run with
//! real-time priority. [`RenderPool::start`] keeps the ones that get it and
//! returns `None` when none do; the engine then renders on the audio thread
//! alone.
//!
//! A node that panics still counts as done, on a worker or on the audio
//! thread. Only when the whole level is done does the panic continue on the
//! audio thread, for the callback's guard to catch: the audio thread never
//! waits for a node that cannot finish, and no worker still uses the graph
//! while the audio thread unwinds.

use std::{
    cell::UnsafeCell,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle, Thread},
    time::{Duration, Instant},
};

use crate::graph::BlockJob;
use crate::realtime::{self, PriorityStatus};

/// How long an idle worker spins for the next level before parking.
const SPIN: Duration = Duration::from_micros(60);
/// Rendering time that is worth one more thread: several times what waking a
/// parked worker takes.
const WORTH_A_WORKER: Duration = Duration::from_micros(15);
/// Levels whose work is remembered separately; deeper ones share the last.
const TRACKED_LEVELS: usize = 64;
/// What a level is taken to cost before it was measured: enough for every
/// worker, so that the first block of a heavy song is not late.
const UNMEASURED_NS: u64 = MAX_WORKERS as u64 * WORTH_A_WORKER.as_nanos() as u64;
/// Levels with fewer nodes render on the audio thread alone.
pub const MIN_PARALLEL_NODES: usize = 2;
/// Most worker threads a pool starts.
pub const MAX_WORKERS: usize = 7;

/// `claim` packs generation (32 bits), level length (16) and next index (16).
fn pack(generation: u64, len: usize, next: usize) -> u64 {
    (generation << 32) | ((len as u64 & 0xFFFF) << 16) | (next as u64 & 0xFFFF)
}

fn unpack(value: u64) -> (u64, usize, usize) {
    (
        value >> 32,
        ((value >> 16) & 0xFFFF) as usize,
        (value & 0xFFFF) as usize,
    )
}

/// The part of a block's duration that one thread may fill before playback
/// wakes another: an eighth. The rest is room for a sudden chord, for the
/// levels that one thread renders alone and for the other programs.
const SHARES: u64 = 8;

/// Workers to wake for a level that took `work_ns` of rendering last time.
fn worthwhile(work_ns: u64, most: usize) -> usize {
    usize::try_from(work_ns / WORTH_A_WORKER.as_nanos() as u64)
        .unwrap_or(usize::MAX)
        .min(most)
}

/// Workers that keep a block of `work_ns` inside its deadline with room to
/// spare, when the block lasts `block_ns`.
fn needed(work_ns: u64, block_ns: u64) -> usize {
    usize::try_from(work_ns.saturating_mul(SHARES) / block_ns.max(1)).unwrap_or(usize::MAX)
}

/// How much rendering time playback's blocks take, against how long they last.
struct Deadline {
    /// Rendering time of a block that would last a second. Follows a rise at
    /// once and a fall slowly.
    work_per_second: u64,
    /// The current block: when it began, how long it lasts and the rendering
    /// time of its levels so far.
    started: Instant,
    block_ns: u64,
    work_ns: u64,
}

impl Deadline {
    fn new() -> Self {
        Self {
            // Unmeasured, so expect a heavy song: every worker helps at first.
            work_per_second: SECOND_NS,
            started: Instant::now(),
            block_ns: 0,
            work_ns: 0,
        }
    }

    fn begin_block(&mut self, frames: usize, sample_rate: u32) {
        let work = self.work_ns.saturating_mul(SECOND_NS);
        if let Some(measured) = work.checked_div(self.block_ns) {
            let faded = self.work_per_second - self.work_per_second / 16;
            self.work_per_second = measured.max(faded);
        }
        self.started = Instant::now();
        self.block_ns = frames as u64 * SECOND_NS / u64::from(sample_rate.max(1));
        self.work_ns = 0;
    }

    fn helpers(&self) -> usize {
        needed(self.work_per_second, SECOND_NS)
    }

    /// The block has taken longer than it should have with the workers it got.
    fn slipping(&self) -> bool {
        self.started.elapsed().as_nanos() as u64 >= 2 * self.block_ns / SHARES
    }
}

const SECOND_NS: u64 = 1_000_000_000;

/// The level being rendered. Written only by the audio thread, and only
/// while no claim for the current generation can still succeed (every
/// claimed node is done), so a worker reads it only after a successful claim.
struct Task {
    job: Option<BlockJob>,
    level: *const usize,
}

struct Shared {
    /// See [`pack`]. A worker may run a node only after claiming its index
    /// with a compare-exchange on this value, which also proves the task it
    /// is about to read belongs to the current generation.
    claim: AtomicU64,
    /// Nodes of the current generation finished.
    done: AtomicUsize,
    /// Rendering time of those nodes, on all threads together. Published by
    /// `done`.
    work_ns: AtomicU64,
    /// No level follows in this callback, so idle workers park at once.
    resting: AtomicBool,
    /// A node of the current level panicked. Published by `done`.
    panicked: AtomicBool,
    quit: AtomicBool,
    task: UnsafeCell<Task>,
}

// SAFETY: `task` is written only by the audio thread between levels, when no
// worker can hold or obtain a claim on it (see `Task`); workers only read it
// after a successful acquire claim, which orders after the write.
unsafe impl Sync for Shared {}
// SAFETY: as above; the raw pointers inside point into the render thread's
// graph, which outlives every level it publishes.
unsafe impl Send for Shared {}

impl Shared {
    /// Claim the next node of the current level, if any is left.
    fn claim(&self) -> Option<usize> {
        let mut current = self.claim.load(Ordering::Acquire);
        loop {
            let (generation, len, next) = unpack(current);
            if next >= len {
                return None;
            }
            match self.claim.compare_exchange_weak(
                current,
                pack(generation, len, next + 1),
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(next),
                Err(actual) => current = actual,
            }
        }
    }

    /// Render one claimed node of the current level. A panic is recorded in
    /// `panicked` and the node counts as done, so [`RenderPool::run_level`]
    /// always sees the level finish.
    ///
    /// # Safety
    /// `slot` must come from a successful [`Self::claim`] of the current
    /// generation, whose task the audio thread published before the claim.
    unsafe fn run(&self, slot: usize) {
        // SAFETY: the claim proves the task is current and stays unchanged
        // until `done` reaches the level length, which includes this slot.
        let task = unsafe { &*self.task.get() };
        let started = Instant::now();
        if let Some(job) = &task.job {
            // SAFETY: each slot is claimed once, so each node index of the
            // level is rendered by exactly one thread, and the level's inputs
            // finished in earlier levels (see `BlockJob::run_node`).
            let rendered = catch_unwind(AssertUnwindSafe(|| unsafe {
                job.run_node(*task.level.add(slot));
            }));
            if let Err(payload) = rendered {
                // Dropping the payload could free on a real-time thread or
                // panic again; leak it (the stream ends here).
                std::mem::forget(payload);
                self.panicked.store(true, Ordering::Relaxed);
            }
        }
        self.work_ns
            .fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        self.done.fetch_add(1, Ordering::Release);
    }
}

/// Worker threads for [`crate::engine::RenderEngine`].
pub struct RenderPool {
    shared: Arc<Shared>,
    threads: Box<[Thread]>,
    handles: Vec<JoinHandle<()>>,
    generation: u64,
    /// Recent rendering time per level depth. Follows a rise at once and a
    /// fall slowly, so work that comes and goes keeps its workers.
    level_ns: [u64; TRACKED_LEVELS],
    /// Playback only.
    deadline: Option<Deadline>,
}

impl RenderPool {
    /// Start `workers` threads (at most [`MAX_WORKERS`]) with real-time
    /// priority, keeping only those that get it unless `require_realtime` is
    /// false (tests and benchmarks). Returns `None` when no worker is left.
    /// Control thread only: spawns threads and may call RTKit.
    pub fn start(workers: usize, require_realtime: bool) -> Option<Self> {
        Self::spawn(workers, true, require_realtime)
    }

    /// Start `workers` threads at normal priority, for offline rendering
    /// (export) that must never compete with the live audio thread.
    pub fn start_offline(workers: usize) -> Option<Self> {
        Self::spawn(workers, false, false)
    }

    fn spawn(workers: usize, realtime: bool, require_realtime: bool) -> Option<Self> {
        let workers = workers.min(MAX_WORKERS);
        if workers == 0 {
            return None;
        }
        let shared = Arc::new(Shared {
            claim: AtomicU64::new(0),
            done: AtomicUsize::new(0),
            work_ns: AtomicU64::new(0),
            resting: AtomicBool::new(true),
            panicked: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            task: UnsafeCell::new(Task {
                job: None,
                level: std::ptr::null(),
            }),
        });
        let mut started = Vec::with_capacity(workers);
        for index in 0..workers {
            let shared = Arc::clone(&shared);
            let (answer, kept) = mpsc::sync_channel(1);
            let handle = thread::Builder::new()
                .name(format!("rusty-render-{index}"))
                .spawn(move || {
                    let status = if realtime {
                        realtime::request_realtime_for_tid(
                            realtime::current_kernel_tid(),
                            realtime::DEFAULT_RT_PRIORITY,
                        )
                    } else {
                        PriorityStatus::Unavailable
                    };
                    let keep = !require_realtime || status.is_realtime();
                    let _ = answer.send(keep);
                    if keep {
                        worker_loop(&shared);
                    }
                });
            // Out of threads: render on the ones that started.
            let Ok(handle) = handle else { break };
            started.push((handle, kept));
        }
        // RTKit answers within its own timeout; wait for every worker's answer.
        let handles: Vec<_> = started
            .into_iter()
            .filter_map(|(handle, kept)| kept.recv().unwrap_or(false).then_some(handle))
            .collect();
        if handles.is_empty() {
            return None;
        }
        Some(Self {
            shared,
            threads: handles.iter().map(|h| h.thread().clone()).collect(),
            handles,
            generation: 0,
            level_ns: [UNMEASURED_NS; TRACKED_LEVELS],
            deadline: realtime.then(Deadline::new),
        })
    }

    pub fn workers(&self) -> usize {
        self.threads.len()
    }

    /// A block of `frames` begins. Its levels follow in `run_level`.
    /// Realtime-safe.
    pub(crate) fn begin_block(&mut self, frames: usize, sample_rate: u32) {
        if let Some(deadline) = &mut self.deadline {
            deadline.begin_block(frames, sample_rate);
        }
    }

    /// Render every node of `level` for `job`, on this thread and as many
    /// workers as it takes (see the module notes), and return once all are done. `depth` is the
    /// level's position in the graph. Realtime-safe.
    ///
    /// # Panics
    /// If a node panicked on any thread, once the whole level is done.
    ///
    /// # Safety
    /// `job` must be valid for the graph whose level this is, the level's
    /// nodes must be distinct, and every node they read must already have
    /// rendered this block. The graph must not be used otherwise until this
    /// returns.
    pub(crate) unsafe fn run_level(&mut self, job: &BlockJob, level: &[usize], depth: usize) {
        // Every claim of the previous generation is done (we waited for it),
        // so no thread can read the task while we replace it.
        // SAFETY: see above; `job` is copied, and `level` outlives the wait.
        unsafe {
            *self.shared.task.get() = Task {
                job: Some(*job),
                level: level.as_ptr(),
            };
        }
        self.generation = self.generation.wrapping_add(1) & 0xFFFF_FFFF;
        self.shared.done.store(0, Ordering::Relaxed);
        self.shared.work_ns.store(0, Ordering::Relaxed);
        self.shared.resting.store(false, Ordering::Relaxed);
        // Release: publishes the task and the reset counts with the claim.
        self.shared
            .claim
            .store(pack(self.generation, level.len(), 0), Ordering::Release);
        let started = Instant::now();
        let recent = &mut self.level_ns[depth.min(TRACKED_LEVELS - 1)];
        let most = self.threads.len().min(level.len().saturating_sub(1));
        let mut woken = worthwhile(*recent, most);
        if let Some(deadline) = &self.deadline {
            woken = woken.min(deadline.helpers());
        }
        for thread in &self.threads[..woken] {
            thread.unpark();
        }
        while let Some(slot) = self.shared.claim() {
            // SAFETY: claimed just now for the task published above.
            unsafe { self.shared.run(slot) };
            // Longer than last time, when a chord starts for example.
            let late = || match &self.deadline {
                Some(deadline) => deadline.slipping(),
                None => started.elapsed() >= WORTH_A_WORKER,
            };
            if woken < most && late() {
                for thread in &self.threads[woken..most] {
                    thread.unpark();
                }
                woken = most;
            }
        }
        while self.shared.done.load(Ordering::Acquire) < level.len() {
            std::hint::spin_loop();
        }
        let work = self.shared.work_ns.load(Ordering::Relaxed);
        *recent = work.max(*recent - *recent / 16);
        if let Some(deadline) = &mut self.deadline {
            deadline.work_ns += work;
        }
        if self.shared.panicked.swap(false, Ordering::Relaxed) {
            // The panic hook already ran on the thread that panicked.
            resume_unwind(Box::new("a node panicked while rendering"));
        }
    }

    /// The callback has no more levels: let idle workers park now instead of
    /// spinning into the gap before the next one. Realtime-safe.
    pub(crate) fn rest(&self) {
        self.shared.resting.store(true, Ordering::Relaxed);
    }
}

fn worker_loop(shared: &Shared) {
    let _flush = crate::denormal::FlushDenormals::new();
    let mut idle_since = Instant::now();
    loop {
        if shared.quit.load(Ordering::Acquire) {
            return;
        }
        if let Some(slot) = shared.claim() {
            // SAFETY: claimed for the current generation's task.
            unsafe { shared.run(slot) };
            idle_since = Instant::now();
            continue;
        }
        if !shared.resting.load(Ordering::Relaxed) && idle_since.elapsed() < SPIN {
            std::hint::spin_loop();
        } else {
            // A level that wants this worker unparks it, also when that
            // happens between the claim above and this call. One that doesn't
            // is rendered by the threads already awake.
            thread::park();
            idle_since = Instant::now();
        }
    }
}

impl Drop for RenderPool {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Release);
        for thread in self.threads.iter() {
            thread.unpark();
        }
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

/// Workers to start for this machine: one fewer than the cores, at most
/// [`MAX_WORKERS`], none on a dual-core. `RUSTIE_RENDER_THREADS` overrides
/// (0 turns multi-core rendering off).
pub fn default_workers() -> usize {
    if let Some(value) = std::env::var_os("RUSTIE_RENDER_THREADS")
        && let Some(n) = value.to_str().and_then(|s| s.parse::<usize>().ok())
    {
        return n.min(MAX_WORKERS);
    }
    let cores = thread::available_parallelism().map_or(1, |n| n.get());
    if cores <= 2 {
        0
    } else {
        (cores - 1).min(MAX_WORKERS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_wakes_only_workers_that_save_time() {
        // Two empty tracks: the audio thread alone.
        assert_eq!(worthwhile(1_000, 1), 0);
        assert_eq!(worthwhile(14_999, 7), 0);
        assert_eq!(worthwhile(45_000, 7), 3);
        // Never more than there are workers or other nodes.
        assert_eq!(worthwhile(10_000_000, 7), 7);
        assert_eq!(worthwhile(10_000_000, 1), 1);
        assert_eq!(worthwhile(UNMEASURED_NS, MAX_WORKERS), MAX_WORKERS);
    }

    #[test]
    fn playback_wakes_only_the_workers_its_deadline_needs() {
        let mut deadline = Deadline::new();
        assert!(deadline.helpers() >= MAX_WORKERS, "an unmeasured song");
        let mut blocks = |count: usize, percent: u64| {
            for _ in 0..count {
                deadline.begin_block(128, 48_000);
                deadline.work_ns = deadline.block_ns * percent / 100;
            }
            deadline.begin_block(128, 48_000);
            deadline.helpers()
        };
        // Sixteen tracks fill a tenth of the block: no help needed.
        assert_eq!(blocks(100, 10), 0);
        assert_eq!(blocks(1, 50), 4, "a rise counts at once");
        assert_eq!(blocks(1, 10), 3, "a fall counts slowly");
        // More than one core can do.
        assert!(blocks(1, 120) >= MAX_WORKERS);
    }
}
