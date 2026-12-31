// SPDX-License-Identifier: GPL-3.0-or-later
//! Where recorded sound belongs when it reaches Rusty late. After a hold-up
//! the sound server delivers everything that waited at once, so the moment a
//! buffer arrives says little about when it was recorded. Its length does.

use std::sync::atomic::{AtomicU64, Ordering};

/// Lateness that ordinary deliveries stay under: one 512-frame fragment at
/// 48 kHz. Below it the moment of arrival decides, as before.
const USUAL_NS: u64 = 10_700_000;
/// Sound to receive before deciding whether a hold-up only delayed it.
const DECIDE_NS: u64 = 100_000_000;
/// The device may run slower than our clock by this part, 1 ms per second.
const DRIFT: u64 = 1_000;

/// Written by the audio callback alone. Allocates and waits for nothing.
#[derive(Debug, Default)]
pub(super) struct SoundArrival {
    /// When the last buffer would have come without a hold-up. Zero at first.
    on_time_ns: AtomicU64,
    /// Lateness when the current hold-up began to end, zero without one, and
    /// the sound received since.
    held_ns: AtomicU64,
    since_ns: AtomicU64,
    /// Lateness of the last buffer.
    late_ns: AtomicU64,
}

/// One buffer's delivery.
pub(super) struct Delivery {
    /// Before a device pause is taken into account.
    pub(super) late_ns: u64,
    /// The moment to place the buffer by. Ordinary unevenness stays as it was
    /// when the input was measured.
    pub(super) placed_ns: u64,
}

impl SoundArrival {
    pub(super) fn note(&self, arrived_ns: u64, length_ns: u64) -> Delivery {
        let last = self.on_time_ns.load(Ordering::Relaxed);
        let expected = last.saturating_add(length_ns + length_ns / DRIFT);
        let mut on_time = if last == 0 {
            arrived_ns
        } else {
            expected.min(arrived_ns)
        };
        let late = arrived_ns - on_time;
        let mut held = self.held_ns.load(Ordering::Relaxed);
        let jump = late > self.late_ns.load(Ordering::Relaxed) + USUAL_NS;
        if jump || (held == 0 && late > USUAL_NS) {
            // Held up, held up again before the last time was read out, or
            // small delays that have added up.
            held = late;
            self.since_ns.store(0, Ordering::Relaxed);
        } else if held != 0 {
            let since = self.since_ns.load(Ordering::Relaxed) + length_ns;
            self.since_ns.store(since, Ordering::Relaxed);
            if since >= DECIDE_NS && late > USUAL_NS && late.saturating_add(since / 2) > held {
                // Waiting sound catches up. This does not: the device made a
                // pause and the sound really is that much later.
                on_time = arrived_ns;
                held = 0;
            } else if late == 0 {
                held = 0;
            }
        }
        self.held_ns.store(held, Ordering::Relaxed);
        self.on_time_ns.store(on_time, Ordering::Relaxed);
        self.late_ns.store(arrived_ns - on_time, Ordering::Relaxed);
        Delivery {
            late_ns: late,
            placed_ns: if held == 0 { arrived_ns } else { on_time },
        }
    }
}

#[cfg(test)]
#[path = "studio_sound_arrival_tests.rs"]
mod sound_arrival_tests;
