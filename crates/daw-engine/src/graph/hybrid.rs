// SPDX-License-Identifier: GPL-3.0-or-later
//! Experiment, off unless `RUSTY_EXPERIMENT_HYBRID` names a number of threads:
//! ordinary-priority threads read Arrangement clips ahead of playback.
//!
//! What a lane of clips held in memory plays depends only on the position, so
//! any thread may read it. Each worker keeps its own copy of a lane (the audio
//! itself is shared) and reads it into small pages past the playback position.
//! The audio thread copies a page that is ready, or reads the clips itself as
//! it does without the experiment. Both sides only `try_lock` a page: neither
//! ever waits, so unlocking never has a sleeper to wake.
//!
//! Inserts, faders, automation, sends, live input and the loop seam stay on
//! the audio thread and run once per block. A page holds none of their state,
//! so a missing page changes where a block is computed, never how it sounds.
//! An edited lane is a new lane with new pages.

use super::{AudioGraph, ClipLane, LaneClipSource, MAX_BLOCK, Source, StereoFrame};
use crate::{parallel::MAX_WORKERS, realtime};
use std::{
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, Thread},
    time::Duration,
};

/// Frames in a page. A read never crosses into the next one.
const PAGE: usize = 2 * MAX_BLOCK;
/// Pages per lane, the one being played included: 43 ms at 48 kHz.
const PAGES: usize = 8;
/// No position yet. Pages start at multiples of `PAGE`, so none starts here.
const NOWHERE: u64 = u64::MAX;
/// Sleep between two looks at the playback position. It doubles up to
/// `POLL << MAX_BACKOFF` while there is nothing to read. That is 32 ms, less
/// than ready pages last at 48 kHz, for playback that starts unannounced.
const POLL: Duration = Duration::from_millis(2);
const MAX_BACKOFF: u32 = 4;

/// Hits and misses of the whole process, for the benchmarks.
#[cfg(test)]
static ALL_READS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

#[derive(Debug)]
struct Page {
    start: u64,
    frames: [StereoFrame; PAGE],
}

/// One lane's pages, shared by the audio thread and one worker.
#[derive(Debug)]
pub(super) struct Pages {
    /// Start of the page that playback last asked for, or is sent to.
    wanted: AtomicU64,
    slots: Box<[Mutex<Page>]>,
    #[cfg(test)]
    hits: AtomicU64,
    #[cfg(test)]
    misses: AtomicU64,
}

impl Pages {
    fn new(count: usize) -> Self {
        Self {
            wanted: AtomicU64::new(NOWHERE),
            slots: (0..count)
                .map(|_| {
                    Mutex::new(Page {
                        start: NOWHERE,
                        frames: [StereoFrame::ZERO; PAGE],
                    })
                })
                .collect(),
            #[cfg(test)]
            hits: AtomicU64::new(0),
            #[cfg(test)]
            misses: AtomicU64::new(0),
        }
    }

    fn slot(&self, start: u64) -> usize {
        (start / PAGE as u64 % self.slots.len() as u64) as usize
    }

    /// Playback is on its way to `position`.
    fn expect(&self, position: u64) {
        let start = position - position % PAGE as u64;
        self.wanted.store(start, Ordering::Relaxed);
    }

    /// Frames from `position` to the end of its page.
    pub(super) fn run_from(position: u64) -> u64 {
        PAGE as u64 - position % PAGE as u64
    }

    /// Fill `out` from a ready page and say whether that was possible. If not,
    /// `out` is unchanged. `out` ends within the page. Realtime-safe.
    pub(super) fn read(&self, position: u64, out: &mut [StereoFrame]) -> bool {
        let offset = (position % PAGE as u64) as usize;
        let start = position - offset as u64;
        self.wanted.store(start, Ordering::Relaxed);
        let ready = self.slots[self.slot(start)].try_lock().is_ok_and(|page| {
            let ready = page.start == start;
            if ready {
                out.copy_from_slice(&page.frames[offset..offset + out.len()]);
            }
            ready
        });
        #[cfg(test)]
        for count in [
            if ready { &self.hits } else { &self.misses },
            &ALL_READS[usize::from(!ready)],
        ] {
            count.fetch_add(1, Ordering::Relaxed);
        }
        ready
    }
}

/// A worker's copy of one lane.
struct Task {
    pages: Arc<Pages>,
    lane: ClipLane,
    /// What this worker, the only writer, left in each slot. Looking there
    /// instead would lock pages that playback is about to copy.
    written: Box<[u64]>,
}

impl Task {
    /// The lane still belongs to a graph.
    fn in_use(&self) -> bool {
        Arc::strong_count(&self.pages) > 1
    }

    /// Read the page `ahead` pages after the playback position, unless it is
    /// there already.
    fn read_ahead(&mut self, ahead: usize) -> bool {
        let wanted = self.pages.wanted.load(Ordering::Relaxed);
        if wanted == NOWHERE {
            return false;
        }
        let Some(start) = wanted.checked_add((ahead * PAGE) as u64) else {
            return false;
        };
        let slot = self.pages.slot(start);
        if self.written[slot] == start {
            return false;
        }
        // Taken: playback is copying the page that this one replaces.
        let Ok(mut page) = self.pages.slots[slot].try_lock() else {
            return false;
        };
        page.start = start;
        page.frames.fill(StereoFrame::ZERO);
        self.lane.render_outside_seam(start, &mut page.frames);
        self.written[slot] = start;
        true
    }
}

/// A lane that plays the same, if it has clips and all of them are in memory.
/// Streamed and stretched ones have a reader that only playback may move.
fn copy_of(lane: &ClipLane) -> Option<ClipLane> {
    if lane.is_empty() {
        return None;
    }
    let clips: Option<Box<[_]>> = lane
        .clips
        .iter()
        .map(|clip| match clip {
            LaneClipSource::Resident(clip) => Some(LaneClipSource::Resident(clip.clone())),
            _ => None,
        })
        .collect();
    Some(ClipLane {
        clips: clips?,
        gains: lane.gains.clone(),
        max_end: lane.max_end.clone(),
        cursor: 0,
        last_position: 0,
        block: 0,
        cued_block: 0,
        seam: None,
        prefetch: None,
    })
}

/// What the control thread has for a worker.
#[derive(Default)]
struct Inbox {
    lanes: Vec<Task>,
    /// Where it just sent playback.
    seek: Option<u64>,
    /// Playback may start or move any moment: sleep little.
    news: bool,
}

#[derive(Default)]
struct Control {
    /// Never touched by the audio thread.
    inbox: Mutex<Inbox>,
    quit: AtomicBool,
    #[cfg(test)]
    hold: AtomicBool,
    #[cfg(test)]
    held: AtomicBool,
}

impl Control {
    fn inbox(&self) -> MutexGuard<'_, Inbox> {
        self.inbox.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct Worker {
    control: Arc<Control>,
    thread: Thread,
}

impl Worker {
    fn tell(&self, news: impl FnOnce(&mut Inbox)) {
        let mut inbox = self.control.inbox();
        news(&mut inbox);
        inbox.news = true;
        drop(inbox);
        self.thread.unpark();
    }
}

impl Drop for Worker {
    /// The thread ends by itself. It owns all it touches, so nobody joins it.
    fn drop(&mut self) {
        self.control.quit.store(true, Ordering::Release);
        self.thread.unpark();
    }
}

/// The read-ahead threads of one engine. Its controller owns them.
pub(crate) struct PlaybackWorkers {
    workers: Box<[Worker]>,
    pages: usize,
}

impl PlaybackWorkers {
    /// As many threads as `RUSTY_EXPERIMENT_HYBRID` asks for, `MAX_WORKERS` at
    /// most. None without it, or if it is not a number.
    pub(crate) fn from_environment() -> Option<Self> {
        let count = std::env::var("RUSTY_EXPERIMENT_HYBRID").ok()?;
        Self::start(count.parse().ok()?, PAGES)
    }

    fn start(count: usize, pages: usize) -> Option<Self> {
        // A thread inherits its priority. With a real-time one, a worker could
        // hold up the callback it is meant to help.
        if realtime::query_thread_scheduler(realtime::current_kernel_tid()).is_realtime() {
            return None;
        }
        let workers: Box<[_]> = (0..count.min(MAX_WORKERS))
            .filter_map(|index| {
                let control = Arc::new(Control::default());
                let shared = Arc::clone(&control);
                let handle = thread::Builder::new()
                    .name(format!("rusty-ahead-{index}"))
                    .spawn(move || work(&shared, pages))
                    .ok()?;
                let thread = handle.thread().clone();
                Some(Worker { control, thread })
            })
            .collect();
        (!workers.is_empty()).then_some(Self { workers, pages })
    }

    /// Hand every lane of `graph` that is all in memory to the workers.
    /// Control thread only, before the audio thread gets the graph.
    pub(crate) fn prepare(&self, graph: &mut AudioGraph) {
        let mut tasks: Vec<Vec<Task>> = self.workers.iter().map(|_| Vec::new()).collect();
        let mut lanes = 0;
        for node in &mut graph.nodes {
            let Source::ClipLane(lane) = &mut node.source else {
                continue;
            };
            let Some(copy) = copy_of(lane) else { continue };
            // An engine may have given this graph back. Nobody fills the pages
            // it got there any more.
            let pages = Arc::new(Pages::new(self.pages));
            lane.prefetch = Some(Arc::clone(&pages));
            tasks[lanes % self.workers.len()].push(Task {
                pages,
                lane: copy,
                written: vec![NOWHERE; self.pages].into(),
            });
            lanes += 1;
        }
        for (worker, tasks) in self.workers.iter().zip(tasks) {
            worker.tell(|inbox| {
                // Were the thread gone, replaced lanes would pile up here.
                inbox.lanes.retain(Task::in_use);
                inbox.lanes.extend(tasks);
            });
        }
    }

    /// A command is on its way that may start playback, or move it to `seek`.
    /// The workers look right away, so that the pages can be there first.
    pub(crate) fn wake(&self, seek: Option<u64>) {
        for worker in &self.workers {
            worker.tell(|inbox| inbox.seek = seek.or(inbox.seek));
        }
    }
}

fn work(control: &Control, pages: usize) {
    let mut tasks: Vec<Task> = Vec::new();
    let mut idle = 0;
    while !control.quit.load(Ordering::Acquire) {
        let Inbox { lanes, seek, news } = std::mem::take(&mut *control.inbox());
        tasks.extend(lanes);
        tasks.retain(Task::in_use);
        if let Some(position) = seek {
            // Should playback be there already, its next read corrects this.
            tasks.iter().for_each(|task| task.pages.expect(position));
        }
        #[cfg(test)]
        if control.hold.load(Ordering::Acquire) {
            control.held.store(true, Ordering::Release);
            thread::park_timeout(POLL);
            continue;
        }
        let mut advanced = false;
        // The page that every lane needs first, then the ones after it.
        for ahead in 0..pages {
            for task in &mut tasks {
                advanced |= task.read_ahead(ahead);
            }
        }
        idle = if advanced || news {
            0
        } else {
            (idle + 1).min(MAX_BACKOFF)
        };
        thread::park_timeout(POLL * (1 << idle));
    }
}

#[cfg(test)]
mod tests;
