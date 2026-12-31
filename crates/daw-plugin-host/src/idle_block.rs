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

/// When a worker may run a block that no stream sent.
#[derive(Default)]
pub struct IdleBlocks {
    played: Option<Instant>,
    ran: Option<Instant>,
}

impl IdleBlocks {
    /// The stream sent a block.
    pub fn played(&mut self) {
        self.played = Some(Instant::now());
    }

    /// Whether a plug-in that asked gets its block with this control packet,
    /// and if so, that it ran. A packet that asks for the state gives it at
    /// once, so that the state holds what the window set last.
    pub fn due(&mut self, wants_state: bool) -> bool {
        self.due_at(Instant::now(), wants_state)
    }

    fn due_at(&mut self, now: Instant, wants_state: bool) -> bool {
        let since = |at: Option<Instant>, gap| at.is_none_or(|at| now.duration_since(at) >= gap);
        let due = since(self.played, STREAM_GAP) && (wants_state || since(self.ran, PERIOD));
        if due {
            self.ran = Some(now);
        }
        due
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
            ran: None,
        };
        assert!(!blocks.due_at(start + Duration::from_millis(249), true));
        assert!(blocks.due_at(start + Duration::from_millis(250), false));
    }

    #[test]
    fn a_parked_plugin_gets_a_block_for_each_save_and_ten_a_second() {
        let start = Instant::now();
        let after = |millis| start + Duration::from_millis(millis);
        let mut blocks = IdleBlocks::default();
        assert!(blocks.due_at(start, false));
        assert!(!blocks.due_at(after(99), false));
        assert!(blocks.due_at(after(99), true));
        assert!(!blocks.due_at(after(198), false));
        assert!(blocks.due_at(after(199), false));
    }
}
