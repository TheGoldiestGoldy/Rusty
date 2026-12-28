// SPDX-License-Identifier: GPL-3.0-or-later
//! One tapped node's PreFx and PostFx frames for one offline render call.
//! Each latency span is written at its own offset, so a later span cannot
//! replace an earlier one.

use crate::StereoFrame;

/// Preallocated for one render call. `push` never allocates.
pub(crate) struct NodeSpans {
    pre_fx: Box<[StereoFrame]>,
    post_fx: Box<[StereoFrame]>,
    filled: usize,
    base: usize,
    broken: bool,
}

impl NodeSpans {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            pre_fx: vec![StereoFrame::ZERO; capacity].into_boxed_slice(),
            post_fx: vec![StereoFrame::ZERO; capacity].into_boxed_slice(),
            filled: 0,
            base: 0,
            broken: false,
        }
    }

    /// Call before each render call.
    pub(crate) fn begin(&mut self) {
        self.filled = 0;
        self.base = 0;
        self.broken = false;
    }

    /// Call before each further graph call within one render call, whose
    /// offsets start at zero again.
    pub(crate) fn rebase(&mut self) {
        self.base = self.filled;
    }

    /// `at` is the frame's offset in the graph call. Frames must arrive in
    /// order. A skipped, repeated or overflowing frame spoils the whole call.
    pub(crate) fn push(&mut self, at: usize, pre_fx: StereoFrame, post_fx: StereoFrame) {
        let at = self.base.saturating_add(at);
        if at != self.filled || at >= self.pre_fx.len() {
            self.broken = true;
            return;
        }
        self.pre_fx[at] = pre_fx;
        self.post_fx[at] = post_fx;
        self.filled += 1;
    }

    /// Pushes one latency span that starts at offset `at` in the graph call.
    pub(crate) fn push_span(&mut self, at: usize, pre_fx: &[StereoFrame], post_fx: &[StereoFrame]) {
        for (i, (&pre, &post)) in pre_fx.iter().zip(post_fx).enumerate() {
            self.push(at.saturating_add(i), pre, post);
        }
    }

    /// PreFx and PostFx for a call of `len` frames, or nothing if any frame
    /// is missing.
    pub(crate) fn taken(&self, len: usize) -> Option<(&[StereoFrame], &[StereoFrame])> {
        (!self.broken && self.filled == len).then(|| (&self.pre_fx[..len], &self.post_fx[..len]))
    }
}

#[cfg(test)]
#[path = "node_spans_tests.rs"]
mod tests;
