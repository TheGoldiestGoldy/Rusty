// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether the engine process can read a graph.

use std::sync::Arc;

use super::{AudioGraph, LaneClipSource, Source, StereoFrame};
use crate::process;

impl AudioGraph {
    /// Whether this graph was built inside [`process::shared`], as far as a
    /// quick look tells: its own lists, and the audio that other code decoded
    /// and handed to it. A graph that was not cannot be sent to the engine process.
    pub fn is_shared(&self) -> bool {
        let audio = |frames: &[StereoFrame]| frames.is_empty() || process::is_shared(frames);
        process::is_shared(self.nodes.as_ptr())
            && process::is_shared(self.topological_order.as_ptr())
            && self
                .sequencer
                .as_deref()
                .is_none_or(|seq| process::is_shared(seq))
            && self.nodes.iter().all(|node| match &node.source {
                Source::Samples { frames, .. }
                | Source::TrimmedSamples { frames, .. }
                | Source::LoopedSamples { frames, .. } => audio(frames),
                Source::ClipLane(lane) => lane.clips.iter().all(|clip| match clip {
                    LaneClipSource::Resident(clip) => audio(&clip.frames),
                    _ => true,
                }),
                Source::LiveInput { monitor, .. } => process::is_shared(Arc::as_ptr(monitor)),
                Source::SoundFont { instrument } => process::is_shared(&raw const **instrument),
                _ => true,
            })
    }
}
