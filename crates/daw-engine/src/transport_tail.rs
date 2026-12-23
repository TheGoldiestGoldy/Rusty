// SPDX-License-Identifier: GPL-3.0-or-later
//! Click-free transport cuts on the live output.
//!
//! Stop and seek end the running signal between two samples. Going straight to
//! the new level is a step, which is heard as a click. This carries the last
//! sample that was played down to zero over a few milliseconds, on top of
//! whatever comes next, so the next pass keeps its own first attack untouched.
//! It only shapes what the device plays: exports, meters and recorded files
//! never pass through it.

use crate::graph::MAX_OUTPUT_PAIRS;

const CHANNELS: usize = MAX_OUTPUT_PAIRS * 2;
const TAIL_MS: u32 = 5;

pub(crate) struct TransportTail {
    /// The last frame handed to the device.
    last: [f32; CHANNELS],
    /// The levels being carried down.
    tail: [f32; CHANNELS],
    total: u32,
    left: u32,
    cut: bool,
}

impl TransportTail {
    pub(crate) fn new(sample_rate: u32) -> Self {
        Self {
            last: [0.0; CHANNELS],
            tail: [0.0; CHANNELS],
            total: (sample_rate / 1000 * TAIL_MS).max(1),
            left: 0,
            cut: false,
        }
    }

    /// The signal was cut: the next frame does not continue the last one.
    pub(crate) fn cut(&mut self) {
        self.cut = true;
    }

    /// Finish one device frame. Realtime-safe.
    #[inline]
    pub(crate) fn apply(&mut self, frame: &mut [f32]) {
        if self.cut {
            self.cut = false;
            self.begin(frame);
        }
        if self.left > 0 {
            let level = self.left as f32 / self.total as f32;
            let level = level * level * (3.0 - 2.0 * level);
            for (sample, tail) in frame.iter_mut().zip(&self.tail) {
                *sample = (*sample + tail * level).clamp(-1.0, 1.0);
            }
            self.left -= 1;
        }
        for (last, sample) in self.last.iter_mut().zip(frame.iter()) {
            *last = *sample;
        }
    }

    fn begin(&mut self, frame: &[f32]) {
        self.tail = [0.0; CHANNELS];
        for ((tail, &last), &next) in self.tail.iter_mut().zip(&self.last).zip(frame) {
            // Carry the old level only where that makes the step smaller. A
            // seek that lands on a similar level needs no help.
            if next.abs() < (next - last).abs() {
                *tail = last;
            }
        }
        self.left = if self.tail.iter().any(|&tail| tail != 0.0) {
            self.total
        } else {
            0
        };
    }
}
