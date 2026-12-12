// SPDX-License-Identifier: GPL-3.0-or-later
use daw_core::time::{PPQ, TempoTimeline};

const PULSE_TICKS: i64 = PPQ / 24;

/// Position on the project tempo map. Deadlines are always derived from an
/// absolute tick, so fractional frames never accumulate across clock pulses.
#[derive(Clone, Copy, Debug)]
pub struct ClockPulse(i64);

impl ClockPulse {
    pub fn at_or_after(timeline: &TempoTimeline, frame: u64) -> Self {
        Self(match frame.checked_sub(1) {
            Some(previous) => timeline.next_grid(previous, PULSE_TICKS),
            None => 0,
        })
    }

    pub fn frame(self, timeline: &TempoTimeline, offset_frames: i64) -> u64 {
        timeline
            .frame_at_tick(self.0)
            .saturating_add_signed(offset_frames)
    }

    pub fn advance(&mut self) {
        self.0 = self.0.saturating_add(PULSE_TICKS);
    }
}
