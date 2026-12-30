// SPDX-License-Identifier: GPL-3.0-or-later
//! Maps one node's untrimmed render blocks onto a project-frame range.

use std::ops::Range;

use crate::StereoFrame;

/// Project frames of one tap, each delivered once. Feed it off the audio thread.
/// Known gap: a full frame count does not prove node coverage. The graph
/// renderer writes each latency span of a split block to `node_out` from
/// offset 0, so after a split `capture_block` holds only the last span.
/// Do not use this as PreFx or PostFx evidence until the renderer proves one
/// span per block. Until then, treat those taps as incomplete.
pub struct AlignedTap {
    range: Range<u64>,
    next: u64,
    lost: u64,
    spoiled: bool,
}

impl AlignedTap {
    pub fn new(range: Range<u64>) -> Option<Self> {
        (range.start < range.end).then_some(Self {
            next: range.start,
            lost: 0,
            spoiled: false,
            range,
        })
    }

    /// `start` is the block's render frame and `latency` the node's delay, both
    /// in frames. `sink` gets new in-range samples and their first project frame.
    ///
    /// A node tap must call this once per internal render block, before the next
    /// one replaces the node buffer. One export call may span several such blocks,
    /// and `lost` cannot detect stale samples passed with a full length.
    pub fn block(
        &mut self,
        start: u64,
        latency: u64,
        samples: &[StereoFrame],
        sink: &mut impl FnMut(u64, &[StereoFrame]),
    ) {
        // Samples still inside the latency belong to no project frame.
        let early = latency.saturating_sub(start).min(samples.len() as u64) as usize;
        let usable = &samples[early..];
        if usable.is_empty() {
            return;
        }
        let first = start.saturating_sub(latency);
        let end = first.saturating_add(usable.len() as u64);
        // An exact replay of a complete block is harmless and is already
        // covered by `next`. A partial overlap cannot be attributed safely,
        // because its samples may differ from the block that filled `next`.
        // The first block may begin in preroll before the requested range.
        // That overlap is expected while `next` is still at the range start.
        if first < self.next && !(self.next == self.range.start && first < self.range.start) {
            if end <= self.next {
                return;
            }
            self.spoil();
            return;
        }
        let gap = first.min(self.range.end).saturating_sub(self.next);
        self.lost += gap;
        self.next += gap;
        let skip = self.next.saturating_sub(first).min(usable.len() as u64) as usize;
        let take = (self.range.end - self.next).min((usable.len() - skip) as u64) as usize;
        if take != 0 {
            sink(self.next, &usable[skip..skip + take]);
            self.next += take as u64;
        }
    }

    /// Frames of the range that no block covered.
    pub fn lost(&self) -> u64 {
        self.lost
    }

    /// Call when a block's node coverage cannot be proven, such as a split
    /// block. The tap never reports complete afterwards, even with every frame
    /// counted.
    pub fn spoil(&mut self) {
        self.spoiled = true;
    }

    /// Spoils unless the engine call was one frame, which cannot hide a split.
    pub fn require_single_span(&mut self, call_frames: usize) {
        if call_frames != 1 {
            self.spoil();
        }
    }

    pub fn complete(&self) -> bool {
        !self.spoiled && self.lost == 0 && self.next == self.range.end
    }
}

/// One node's PreFx and PostFx taps, each mapped with its own delay.
pub(super) struct NodeTaps {
    pre: AlignedTap,
    post: AlignedTap,
    latency: Option<(u64, u64)>,
}

impl NodeTaps {
    pub(super) fn new(range: Range<u64>) -> Option<Self> {
        Some(Self {
            pre: AlignedTap::new(range.clone())?,
            post: AlignedTap::new(range)?,
            latency: None,
        })
    }

    /// `latency` holds the PreFx and PostFx delays in frames. A missing delay
    /// (unknown node), missing frames (lost tap) or a delay that differs from
    /// the first block's spoils both taps for good.
    pub(super) fn block(
        &mut self,
        start: u64,
        latency: Option<(u64, u64)>,
        frames: Option<(&[StereoFrame], &[StereoFrame])>,
        pre: &mut impl FnMut(u64, &[StereoFrame]),
        post: &mut impl FnMut(u64, &[StereoFrame]),
    ) {
        let (Some(latency), Some((before, after))) = (latency, frames) else {
            self.spoil();
            return;
        };
        if *self.latency.get_or_insert(latency) != latency {
            self.spoil();
            return;
        }
        self.pre.block(start, latency.0, before, pre);
        self.post.block(start, latency.1, after, post);
    }

    fn spoil(&mut self) {
        self.pre.spoil();
        self.post.spoil();
    }

    pub(super) fn complete(&self) -> bool {
        self.pre.complete() && self.post.complete()
    }
}

#[cfg(test)]
#[path = "tap_tests.rs"]
mod tests;
