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

use super::{AudioGraph, ClipLane, LaneClipSource, MAX_BLOCK, NodeKind, Source, StereoFrame};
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
/// `POLL << MAX_BACKOFF` (64 ms) while there is nothing to read.
const POLL: Duration = Duration::from_millis(2);
const MAX_BACKOFF: u32 = 5;

#[derive(Debug)]
struct Page {
    start: u64,
    frames: [StereoFrame; PAGE],
}

/// One lane's pages, shared by the audio thread and one worker.
#[derive(Debug)]
pub(super) struct Pages {
    /// Start of the page that playback last asked for.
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
        if ready { &self.hits } else { &self.misses }.fetch_add(1, Ordering::Relaxed);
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

/// A lane that plays the same, if all of its clips are in memory. Streamed and
/// stretched clips have a reader of their own that only playback may move.
fn copy_of(lane: &ClipLane) -> Option<ClipLane> {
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

#[derive(Default)]
struct Control {
    /// Never touched by the audio thread.
    incoming: Mutex<Vec<Task>>,
    quit: AtomicBool,
    #[cfg(test)]
    hold: AtomicBool,
    #[cfg(test)]
    held: AtomicBool,
}

impl Control {
    fn incoming(&self) -> MutexGuard<'_, Vec<Task>> {
        self.incoming.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct Worker {
    control: Arc<Control>,
    thread: Thread,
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
    /// As many threads as `RUSTY_EXPERIMENT_HYBRID` asks for; normally none.
    pub(crate) fn from_environment() -> Option<Self> {
        let count = std::env::var("RUSTY_EXPERIMENT_HYBRID").ok()?;
        Self::start(count.parse().ok()?, PAGES)
    }

    fn start(count: usize, pages: usize) -> Option<Self> {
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

    /// Hand the plain playback tracks of `graph` to the workers: Arrangement
    /// audio with no inserts and no Session clips. Control thread only, before
    /// the audio thread gets the graph.
    pub(crate) fn prepare(&self, graph: &mut AudioGraph) {
        let mut tasks: Vec<Vec<Task>> = self.workers.iter().map(|_| Vec::new()).collect();
        let mut lanes = 0;
        for node in &mut graph.nodes {
            if node.kind != NodeKind::AudioTrack
                || node.session.is_some()
                || node.effects.needs_performance_preroll()
            {
                continue;
            }
            let Source::ClipLane(lane) = &mut node.source else {
                continue;
            };
            if lane.is_empty() || lane.prefetch.is_some() {
                continue;
            }
            let Some(copy) = copy_of(lane) else { continue };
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
            let mut incoming = worker.control.incoming();
            // Were the thread gone, replaced lanes would pile up here.
            incoming.retain(Task::in_use);
            incoming.extend(tasks);
            drop(incoming);
            worker.thread.unpark();
        }
    }
}

fn work(control: &Control, pages: usize) {
    // A thread inherits its priority. With real-time priority this one could
    // hold up the callback it is meant to help, so it leaves the work to it.
    if realtime::query_thread_scheduler(realtime::current_kernel_tid()).is_realtime() {
        return;
    }
    let mut tasks: Vec<Task> = Vec::new();
    let mut idle = 0;
    while !control.quit.load(Ordering::Acquire) {
        tasks.append(&mut control.incoming());
        tasks.retain(Task::in_use);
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
        idle = if advanced {
            0
        } else {
            (idle + 1).min(MAX_BACKOFF)
        };
        thread::park_timeout(POLL * (1 << idle));
    }
}

#[cfg(test)]
mod tests;
