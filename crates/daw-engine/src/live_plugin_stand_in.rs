// SPDX-License-Identifier: GPL-3.0-or-later
//! At a live swap the running plug-in moves to the new graph, and the unused
//! one built for that graph takes its place in the fading old one. The
//! stand-in must not be noticed there, by this channel or any other.
use super::LivePluginEffect;

impl LivePluginEffect {
    /// Take over what the fading graph needs from `running`. Audio thread:
    /// no allocation and no free.
    pub(crate) fn stand_in_for(&mut self, running: &mut Self) {
        // The old graph delays every other channel to match this one.
        self.bridge_delay = running.bridge_delay;
        self.audible_latency = Some(running.audible_latency());
    }
}
