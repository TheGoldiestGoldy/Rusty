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
//! wake only for a worker that is parked). Workers spin briefly after a level
//! so the next level of the same block finds them awake, then park until the
//! next callback.
//!
//! A worker that stalls mid-node stalls the audio thread, so workers run with
//! real-time priority. [`RenderPool::start`] returns `None` when they cannot
//! get it, and the engine then renders on the audio thread alone.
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
    },
    thread::{self, JoinHandle, Thread},
    time::{Duration, Instant},
};

use crate::graph::BlockJob;
use crate::realtime::{self, PriorityStatus};

/// How long an idle worker spins before parking.
const SPIN: Duration = Duration::from_micros(60);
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
        self.done.fetch_add(1, Ordering::Release);
    }
}

/// Worker threads for [`crate::engine::RenderEngine`].
pub struct RenderPool {
    shared: Arc<Shared>,
    threads: Box<[Thread]>,
    handles: Vec<JoinHandle<()>>,
    generation: u64,
}

impl RenderPool {
    /// Start `workers` threads (at most [`MAX_WORKERS`]) with real-time
    /// priority. Returns `None` when `workers` is 0 or no worker got real-time
    /// scheduling, unless `require_realtime` is false (tests and benchmarks).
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
            panicked: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            task: UnsafeCell::new(Task {
                job: None,
                level: std::ptr::null(),
            }),
        });
        let granted = Arc::new(AtomicUsize::new(0));
        let reported = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::with_capacity(workers);
        for index in 0..workers {
            let shared = Arc::clone(&shared);
            let granted = Arc::clone(&granted);
            let reported = Arc::clone(&reported);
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
                    if matches!(
                        status,
                        PriorityStatus::GrantedDirect
                            | PriorityStatus::GrantedRtkit
                            | PriorityStatus::AlreadyRealtime { .. }
                    ) {
                        granted.fetch_add(1, Ordering::Relaxed);
                    }
                    reported.fetch_add(1, Ordering::Release);
                    worker_loop(&shared);
                })
                .ok()?;
            handles.push(handle);
        }
        let threads = handles.iter().map(|h| h.thread().clone()).collect();
        let pool = Self {
            shared,
            threads,
            handles,
            generation: 0,
        };
        // RTKit answers within its own timeout; wait for every worker's answer.
        while reported.load(Ordering::Acquire) < workers {
            thread::sleep(Duration::from_millis(1));
        }
        if require_realtime && granted.load(Ordering::Relaxed) < workers {
            return None; // Dropping the pool stops the workers.
        }
        Some(pool)
    }

    pub fn workers(&self) -> usize {
        self.threads.len()
    }

    /// Render every node of `level` for `job`, on this thread and the workers,
    /// and return once all are done. Realtime-safe.
    ///
    /// # Panics
    /// If a node panicked on any thread, once the whole level is done.
    ///
    /// # Safety
    /// `job` must be valid for the graph whose level this is, the level's
    /// nodes must be distinct, and every node they read must already have
    /// rendered this block. The graph must not be used otherwise until this
    /// returns.
    pub(crate) unsafe fn run_level(&mut self, job: &BlockJob, level: &[usize]) {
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
        // Release: publishes the task and the reset count with the claim.
        self.shared
            .claim
            .store(pack(self.generation, level.len(), 0), Ordering::Release);
        for thread in self.threads.iter() {
            thread.unpark();
        }
        while let Some(slot) = self.shared.claim() {
            // SAFETY: claimed just now for the task published above.
            unsafe { self.shared.run(slot) };
        }
        while self.shared.done.load(Ordering::Acquire) < level.len() {
            std::hint::spin_loop();
        }
        if self.shared.panicked.swap(false, Ordering::Relaxed) {
            // The panic hook already ran on the thread that panicked.
            resume_unwind(Box::new("a node panicked while rendering"));
        }
    }
}

fn worker_loop(shared: &Shared) {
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
        if idle_since.elapsed() < SPIN {
            std::hint::spin_loop();
        } else {
            // A level published after this check unparks us; one published
            // before it is seen by the claim above on the next turn.
            thread::park_timeout(Duration::from_millis(50));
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
