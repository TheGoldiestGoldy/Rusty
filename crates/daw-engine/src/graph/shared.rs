// SPDX-License-Identifier: GPL-3.0-or-later
//! What the engine process and the app each have of a graph.

use std::sync::{
    Arc, Mutex, PoisonError, Weak,
    atomic::{AtomicBool, Ordering},
};

use super::{AudioGraph, LaneClipSource, Source};
use crate::process;

/// Something the app keeps running for a graph until the graph is dropped.
pub(crate) trait AppWork: Send + Sync {
    /// What dropping its part of the graph would do. The graph itself is not
    /// touched. Doing it twice changes nothing.
    fn end(&self);

    /// Whether the app may be waiting for this to end.
    fn awaited(&self) -> bool {
        false
    }
}

/// Ends the bridge of a plug-in, and with it the plug-in's process.
impl AppWork for AtomicBool {
    fn end(&self) {
        self.store(true, Ordering::Release);
    }
}

pub(crate) type AppWorkItem = Weak<dyn AppWork>;

/// What the app runs for the graphs it handed to one engine. When the engine
/// process is lost, its graphs are never dropped, so this has to end that work.
#[derive(Clone, Default)]
pub(crate) struct AppWorkList(Arc<Mutex<Vec<AppWorkItem>>>);

impl AppWorkList {
    pub fn add(&self, work: Vec<AppWorkItem>) {
        let mut list = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // A live swap moves plug-ins and voices to the next graph, so only
        // what was dropped is over.
        list.retain(|item| item.strong_count() != 0);
        list.extend(work);
    }

    /// The engine process is lost. End at once what the window may be waiting
    /// for. Plug-ins go on until the app has taken what only they know.
    pub fn end_awaited(&self) {
        let list = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        for work in list.iter().filter_map(Weak::upgrade) {
            if work.awaited() {
                work.end();
            }
        }
    }

    pub fn end(&self) {
        let list = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        for work in list.iter().filter_map(Weak::upgrade) {
            work.end();
        }
    }
}

impl AudioGraph {
    /// Everything the app runs for this graph.
    pub(crate) fn app_work(&self) -> Vec<AppWorkItem> {
        let mut work = Vec::new();
        for node in &self.nodes {
            node.effects.app_work(&mut work);
            if let Source::ClipLane(lane) = &node.source {
                work.extend(lane.clips.iter().filter_map(|clip| match clip {
                    LaneClipSource::Streamed(clip) => Some(clip.app_work()),
                    LaneClipSource::Warped(clip) => Some(clip.app_work()),
                    LaneClipSource::Resident(_)
                    | LaneClipSource::Offline(_)
                    | LaneClipSource::Beats(_) => None,
                }));
            }
            if let Some(session) = &node.session {
                session.app_work(&mut work);
            }
        }
        work
    }

    /// Check the graph and its sources before handing them to the engine.
    /// A shared node list does not imply a shared source: the caller may
    /// have built the voice, lane or sample buffer before entering `shared`.
    pub fn is_shared(&self) -> bool {
        process::is_shared(self.nodes.as_ptr())
            && process::is_shared(self.topological_order.as_ptr())
            && self
                .sequencer
                .as_deref()
                .is_none_or(|seq| process::is_shared(seq))
            && self.nodes.iter().all(|node| match &node.source {
                Source::Samples { frames, .. }
                | Source::TrimmedSamples { frames, .. }
                | Source::LoopedSamples { frames, .. } => process::is_shared(Arc::as_ptr(frames)),
                Source::ClipLane(lane) => {
                    shared_slice(&lane.clips)
                        && shared_slice(&lane.gains)
                        && shared_slice(&lane.max_end)
                        && lane.clips.iter().all(|clip| match clip {
                            LaneClipSource::Resident(clip) => {
                                process::is_shared(Arc::as_ptr(&clip.frames))
                            }
                            LaneClipSource::Streamed(clip) => clip.is_shared(),
                            LaneClipSource::Beats(clip) => clip.is_shared(),
                            LaneClipSource::Warped(clip) => clip.is_shared(),
                            // File-backed readers belong to the offline renderer.
                            LaneClipSource::Offline(_) => false,
                        })
                }
                Source::MidiSine { voices, .. } => process::is_shared(&**voices),
                Source::RackMidi(source) => source.is_shared(),
                Source::TimelineMetronome { timeline, .. } => timeline.is_shared(),
                Source::LiveInput { monitor, .. } => process::is_shared(Arc::as_ptr(monitor)),
                #[cfg(feature = "native-pipewire")]
                Source::PipeWireInput {
                    capture, fallback, ..
                } => {
                    process::is_shared(Arc::as_ptr(capture))
                        && process::is_shared(Arc::as_ptr(fallback))
                }
                Source::SoundFont { instrument } => process::is_shared(&raw const **instrument),
                Source::Silence | Source::Metronome { .. } | Source::Tone { .. } => true,
            })
    }
}

// Empty boxed slices have no allocation. Arcs, even empty ones, own counters.
pub(super) fn shared_slice<T>(items: &[T]) -> bool {
    items.is_empty() || process::is_shared(items.as_ptr())
}
