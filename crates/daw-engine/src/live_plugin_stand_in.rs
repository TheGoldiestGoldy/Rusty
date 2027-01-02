// SPDX-License-Identifier: GPL-3.0-or-later
//! At a live swap the running plug-in moves to the new graph, and the unused
//! one built for that graph takes its place in the fading old one. The
//! stand-in must not be noticed there, by this channel or any other.
//!
//! What a plug-in gives now was fed to it at least its bridge padding ago, so
//! for the length of the fade the running one gives just what the old graph
//! would have, whatever the edit changed. It renders each sample in the new
//! graph first, then the stand-in repeats it in the old one.
use super::{LIVE_BLOCK, LivePluginEffect, SHARED_LIVE_DELAY_BLOCKS};
use crate::graph::StereoFrame;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

const _: () = assert!(
    SHARED_LIVE_DELAY_BLOCKS * LIVE_BLOCK >= crate::engine::LIVE_SWAP_FADE_FRAMES as usize,
    "a swap fade longer than the padding would hear the edit in a lent plug-in"
);

// Only the audio thread reads and writes, one sample at a time.
pub(super) fn write(sound: &AtomicU64, frame: StereoFrame) {
    let bits = u64::from(frame.left.to_bits()) << 32 | u64::from(frame.right.to_bits());
    sound.store(bits, Ordering::Relaxed);
}

pub(super) fn read(sound: &AtomicU64) -> StereoFrame {
    let bits = sound.load(Ordering::Relaxed);
    StereoFrame {
        left: f32::from_bits((bits >> 32) as u32),
        right: f32::from_bits(bits as u32),
    }
}

impl LivePluginEffect {
    /// Take over what the fading graph needs from `running`. Audio thread:
    /// no allocation and no free.
    pub(crate) fn stand_in_for(&mut self, running: &mut Self) {
        // The old graph delays every other channel to match this one.
        self.bridge_delay = running.bridge_delay;
        self.audible_latency = Some(running.audible_latency());
        // Filling an empty option frees nothing, unlike replacing `sound`.
        self.lent = Some(Arc::clone(&running.sound));
    }
}
