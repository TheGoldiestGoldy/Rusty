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
//! wake only for a worker that is parked). A level wakes as many workers as it
//! has nodes for. Workers that a later level of the same callback can use spin
//! briefly so that it finds them awake. The others park at once: most levels
//! after the first have few nodes, and spinning costs as much as rendering.
//! This follows from the graph alone, never from how long blocks took, so a
//! block that is suddenly heavy gets the same help as any other.
//!
//! A worker that stalls mid-node stalls the audio thread, so workers run with
//! real-time priority. A refused worker sleeps until the engine gets it
//! priority. With no grants the audio thread renders alone.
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
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::graph::BlockJob;
use crate::process::limits::WorkerPriority;
use crate::realtime;

/// How long an idle worker spins before parking.
const SPIN: Duration = Duration::from_micros(60);
/// Levels with fewer nodes render on the audio thread alone.
pub const MIN_PARALLEL_NODES: usize = 2;
/// Most worker threads a pool starts.
pub const MAX_WORKERS: usize = 7;
/// Most of them for playback when each has to ask RealtimeKit. It answers 25
/// requests in 20 seconds, for all programs of the account together, and every
/// restart of the audio asks again. More workers would also cost an ordinary
/// song clearly more processor time and save little.
const MAX_ASKING_WORKERS: usize = 3;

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
    /// How many workers the rest of this callback can use after the current
    /// level. The others need not wait for it.
    stay: AtomicUsize,
    /// How long those wait before they park as well.
    spin: Duration,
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
    fn claim(&self, priority: WorkerPriority) -> Option<usize> {
        let mut current = self.claim.load(Ordering::Acquire);
        loop {
            let (generation, len, next) = unpack(current);
            // Also covers workers still spinning when the kernel warned.
            if next >= len || !priority.may_claim() {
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

struct Worker {
    handle: JoinHandle<()>,
    priority: WorkerPriority,
}

/// Worker threads for [`crate::engine::RenderEngine`].
pub struct RenderPool {
    shared: Arc<Shared>,
    workers: Vec<Worker>,
    generation: u64,
}

impl RenderPool {
    /// Start `workers` threads (at most [`MAX_WORKERS`]) with real-time
    /// priority. Returns `None` when no worker can run or retry. In the engine
    /// process a pool may start with zero active workers while priority is
    /// pending. Tests and benchmarks can set `require_realtime` to false.
    /// Control thread only: spawns threads and may call RTKit.
    pub fn start(workers: usize, require_realtime: bool) -> Option<Self> {
        Self::spawn(workers, true, require_realtime, SPIN)
    }

    /// Start `workers` threads at normal priority, for offline rendering
    /// (export) that must never compete with the live audio thread.
    pub fn start_offline(workers: usize) -> Option<Self> {
        Self::spawn(workers, false, false, SPIN)
    }

    fn spawn(
        workers: usize,
        realtime: bool,
        require_realtime: bool,
        spin: Duration,
    ) -> Option<Self> {
        let workers = workers.min(MAX_WORKERS);
        if workers == 0 {
            return None;
        }
        let shared = Arc::new(Shared {
            claim: AtomicU64::new(0),
            done: AtomicUsize::new(0),
            stay: AtomicUsize::new(0),
            spin,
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
            let (place, placed) = mpsc::sync_channel(1);
            let handle = thread::Builder::new()
                .name(format!("rusty-render-{index}"))
                .spawn(move || {
                    let priority = if require_realtime {
                        let Some(priority) = realtime::request_render_worker() else {
                            return;
                        };
                        priority
                    } else {
                        if realtime {
                            realtime::request_realtime_for_tid(
                                realtime::current_kernel_tid(),
                                realtime::DEFAULT_RT_PRIORITY,
                            );
                        }
                        WorkerPriority::Unrestricted
                    };
                    if answer.send(priority).is_ok()
                        && let Ok(place) = placed.recv()
                    {
                        worker_loop(&shared, place, priority);
                    }
                });
            // Out of threads: render on the ones that started.
            let Ok(handle) = handle else { break };
            started.push((handle, kept, place));
        }
        let mut workers = Vec::with_capacity(started.len());
        for (handle, kept, place) in started {
            if let Ok(priority) = kept.recv() {
                let _ = place.send(workers.len());
                workers.push(Worker { handle, priority });
            }
        }
        if workers.is_empty() {
            return None;
        }
        Some(Self {
            shared,
            workers,
            generation: 0,
        })
    }

    fn active(&self) -> impl Iterator<Item = &Worker> {
        self.workers
            .iter()
            .filter(|worker| worker.priority.active())
    }

    pub(crate) fn has_workers(&self) -> bool {
        self.active().next().is_some()
    }

    /// Workers that may render right now, excluding pending grants.
    pub fn workers(&self) -> usize {
        self.active().count()
    }

    /// Render every node of `level` for `job`, on this thread and the workers,
    /// and return once all are done. `later` is the size of the largest level
    /// that still follows in this callback. Realtime-safe.
    ///
    /// # Panics
    /// If a node panicked on any thread, once the whole level is done.
    ///
    /// # Safety
    /// `job` must be valid for the graph whose level this is, the level's
    /// nodes must be distinct, and every node they read must already have
    /// rendered this block. The graph must not be used otherwise until this
    /// returns.
    pub(crate) unsafe fn run_level(&mut self, job: &BlockJob, level: &[usize], later: usize) {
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
        self.shared.stay.store(helpers(later), Ordering::Relaxed);
        // Release: publishes the task and the reset count with the claim.
        self.shared
            .claim
            .store(pack(self.generation, level.len(), 0), Ordering::Release);
        // Admission is per level. A grant after this scan can help on the
        // next level; it never owns a slot here. Waking every refused thread
        // would charge the callback for helpers that cannot claim any work.
        for worker in self.active().take(helpers(level.len())) {
            worker.handle.thread().unpark();
        }
        while let Some(slot) = self.shared.claim(WorkerPriority::Unrestricted) {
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

    /// The callback is done: let workers that still wait for a level park.
    pub(crate) fn rest(&self) {
        self.shared.stay.store(0, Ordering::Relaxed);
    }
}

/// Workers that a level of `nodes` can use. The audio thread renders too.
fn helpers(nodes: usize) -> usize {
    nodes.saturating_sub(1)
}

/// `place` is the worker's index in the pool.
fn worker_loop(shared: &Shared, place: usize, priority: WorkerPriority) {
    let mut idle_since = Instant::now();
    loop {
        if shared.quit.load(Ordering::Acquire) {
            return;
        }
        if let Some(slot) = shared.claim(priority) {
            // SAFETY: claimed for the current generation's task.
            unsafe { shared.run(slot) };
            idle_since = Instant::now();
            continue;
        }
        if place < shared.stay.load(Ordering::Relaxed)
            && idle_since.elapsed() < shared.spin
            && priority.active()
        {
            std::hint::spin_loop();
        } else {
            // Even if another worker took the last node before this one
            // woke, notice a revoked grant before going to sleep again.
            priority.may_claim();
            // A level that needs us and is published after this check unparks
            // us; one published before it is seen by the claim above on the
            // next turn.
            thread::park();
            idle_since = Instant::now();
        }
    }
}

impl Drop for RenderPool {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Release);
        for worker in &self.workers {
            worker.handle.thread().unpark();
        }
        for worker in self.workers.drain(..) {
            let _ = worker.handle.join();
        }
    }
}

/// Workers to start for this machine: one fewer than the cores, at most
/// [`MAX_WORKERS`], none on a dual-core. `RUSTIE_RENDER_THREADS` overrides
/// (0 turns multi-core rendering off).
pub fn default_workers() -> usize {
    workers(|| MAX_WORKERS)
}

/// Like [`default_workers`], for playback, whose workers need real-time
/// priority. Control thread only.
pub fn playback_workers() -> usize {
    workers(|| {
        if realtime::has_own_permission() {
            MAX_WORKERS
        } else {
            MAX_ASKING_WORKERS
        }
    })
}

fn workers(most: impl FnOnce() -> usize) -> usize {
    if let Some(value) = std::env::var_os("RUSTIE_RENDER_THREADS")
        && let Some(n) = value.to_str().and_then(|s| s.parse::<usize>().ok())
    {
        return n.min(MAX_WORKERS);
    }
    let cores = thread::available_parallelism().map_or(1, |n| n.get());
    if cores <= 2 {
        0
    } else {
        (cores - 1).min(most())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{GraphBuilder, NodeSpec};

    /// Processor time that a worker has used.
    fn used(worker: &JoinHandle<()>) -> Duration {
        use std::os::unix::thread::JoinHandleExt;
        let mut clock = 0;
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: the thread runs until it is joined, and both results go into
        // valid places.
        unsafe {
            assert_eq!(
                libc::pthread_getcpuclockid(worker.as_pthread_t(), &mut clock),
                0
            );
            assert_eq!(libc::clock_gettime(clock, &mut time), 0);
        }
        Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
    }

    #[test]
    fn only_workers_that_a_later_level_can_use_wait_for_it() {
        let mut graph = GraphBuilder::new(48_000);
        for id in 1..=4 {
            graph.add_node(NodeSpec::midi(id));
            graph.route(id, 5, 1.0);
        }
        graph.add_node(NodeSpec::master(5));
        let mut graph = graph.build().unwrap();
        let mut pool = RenderPool::spawn(3, false, false, Duration::from_secs(600)).unwrap();
        let waits = |pool: &RenderPool, place: usize| {
            let before = used(&pool.workers[place].handle);
            thread::sleep(Duration::from_millis(20));
            used(&pool.workers[place].handle) > before
        };
        let until = |reached: &dyn Fn() -> bool, or: &str| {
            let started = Instant::now();
            while !reached() {
                assert!(started.elapsed() < Duration::from_secs(20), "{or}");
            }
        };
        let (job, levels) = graph.block_job_at(0, 0, 32, true, 0);
        // The largest level that follows has two nodes: one for this thread.
        // SAFETY: the first level reads no other, and nothing else uses the
        // graph.
        unsafe { pool.run_level(&job, &levels[0], 2) };
        for place in [1, 2] {
            until(&|| !waits(&pool, place), "a worker waits for nothing");
        }
        until(&|| waits(&pool, 0), "the useful worker sleeps");
        pool.rest();
        until(&|| !waits(&pool, 0), "a worker waits after the callback");
    }
}
