// SPDX-License-Identifier: GPL-3.0-or-later
//! Blocks for a plug-in that gets no audio.
//!
//! Stop parks the stream. Its workers stay and get control packets only. Many
//! plug-ins take a value from their own window only in a block, so a knob
//! turned then would be neither saved nor reported. A plug-in that asks gets
//! one block for it. Play starts new plug-ins, so a tail or a note that such a
//! block moves on is never heard.
use std::time::{Duration, Instant};

/// A stream that plays sends its next block sooner than this with any buffer
/// a sound card offers: 8,192 frames at 44.1 kHz take 186 ms. Its own blocks
/// serve the plug-in then, and one more between two of them would be heard.
const STREAM_GAP: Duration = Duration::from_millis(250);
/// A plug-in that asks all the time gets a block this often.
const PERIOD: Duration = Duration::from_millis(100);

/// When a worker may run a block that no stream sent, and when it may ask the
/// plug-in for its state.
#[derive(Default)]
pub struct IdleBlocks {
    played: Option<Instant>,
    ran: Option<Instant>,
    save_waits: bool,
}

impl IdleBlocks {
    /// The stream sent a block. Call it before and after the plug-in runs it:
    /// the first one may take longer than `STREAM_GAP`.
    pub fn played(&mut self) {
        self.played = Some(Instant::now());
    }

    /// A packet asked for the plug-in's state.
    pub fn save_asked(&mut self) {
        self.save_waits = true;
    }

    /// Whether a plug-in that asked gets its block with this control packet,
    /// and if so, that it ran. While a save waits, it gets one at once.
    pub fn due(&mut self) -> bool {
        self.due_at(Instant::now())
    }

    fn due_at(&mut self, now: Instant) -> bool {
        let since = |at: Option<Instant>, gap| at.is_none_or(|at| now.duration_since(at) >= gap);
        let due = since(self.played, STREAM_GAP) && (self.save_waits || since(self.ran, PERIOD));
        if due {
            self.ran = Some(now);
        }
        due
    }

    /// Whether to ask the plug-in for its state now. A save waits while the
    /// plug-in is `owed` a block, so that the state holds what its window set
    /// last. The block comes from the stream or, at the latest after
    /// `STREAM_GAP`, from `due`.
    pub fn save_now(&mut self, owed: bool) -> bool {
        let now = self.save_waits && !owed;
        self.save_waits &= owed;
        now
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_that_plays_gets_no_block_between_its_own() {
        let start = Instant::now();
        let mut blocks = IdleBlocks {
            played: Some(start),
            ..IdleBlocks::default()
        };
        blocks.save_asked();
        assert!(!blocks.due_at(start + Duration::from_millis(249)));
        assert!(blocks.due_at(start + Duration::from_millis(250)));
    }

    #[test]
    fn a_parked_plugin_gets_a_block_for_each_save_and_ten_a_second() {
        let start = Instant::now();
        let after = |millis| start + Duration::from_millis(millis);
        let mut blocks = IdleBlocks::default();
        assert!(blocks.due_at(start));
        assert!(!blocks.due_at(after(99)));
        blocks.save_asked();
        assert!(blocks.due_at(after(99)));
        assert!(blocks.save_now(false));
        assert!(!blocks.due_at(after(198)));
        assert!(blocks.due_at(after(199)));
    }

    #[test]
    fn a_save_waits_for_the_block_and_is_asked_for_once() {
        let mut blocks = IdleBlocks::default();
        assert!(!blocks.save_now(false), "nobody asked");
        blocks.save_asked();
        assert!(!blocks.save_now(true));
        assert!(blocks.save_now(false));
        assert!(!blocks.save_now(false));
    }
}
