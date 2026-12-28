// SPDX-License-Identifier: GPL-3.0-or-later
//! The offline-only public surface of the MF02 node tap.
use super::{AudioGraph, StereoFrame};

impl AudioGraph {
    /// Whether an offline node tap is installed. The render engine uses this
    /// to keep the graph's span observer on the same serial path as the tap.
    pub(crate) fn has_node_tap(&self) -> bool {
        self.node_tap.is_some()
    }

    /// Offline-only surface for the MF02 node tap: reserves `frames` before any
    /// render. `false` for an unknown node. Never call it on a graph that an
    /// audio callback owns.
    #[doc(hidden)]
    pub fn install_offline_node_tap(&mut self, node: usize, frames: usize) -> bool {
        self.install_node_tap(node, frames)
    }

    /// The pre and post frames of the last render call, or `None` when the tap
    /// cannot vouch for all `frames`.
    #[doc(hidden)]
    pub fn offline_node_tap(&self, frames: usize) -> Option<(&[StereoFrame], &[StereoFrame])> {
        self.read_node_tap().and_then(|tap| tap.taken(frames))
    }
}

#[cfg(test)]
#[path = "node_tap_tests.rs"]
mod tests;
