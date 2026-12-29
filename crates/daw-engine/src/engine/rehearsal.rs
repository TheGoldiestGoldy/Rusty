// SPDX-License-Identifier: GPL-3.0-or-later
//! In tests, whether the engine process could play what a renderer was just
//! given (see `process::audit`).

use std::time::{Duration, Instant};

use super::RenderEngine;

/// Kinds of hand-over: each queue, and the first graph.
const KINDS: usize = 10;
/// Rehearsals of one kind for one renderer.
const TIMES: u8 = 3;
/// Callbacks to play on after the hand-over.
const CALLBACKS: usize = 9;
/// Longest that rehearsals hold up one renderer, all together. Many tests wait a
/// few seconds for their callback, and on a slow computer one rehearsal can take
/// a few tenths of one.
const LONGEST: Duration = Duration::from_secs(1);

/// How often each kind was rehearsed, and how long that took. `None` when the
/// renderer's first graph is not shared, so that it only ever plays in the app.
pub(super) type Rehearsed = Option<([u8; KINDS], Duration)>;

impl RenderEngine {
    /// Call before a callback of the live renderer.
    pub(super) fn rehearse(&mut self, data: &mut [f32], channels: usize, now_ns: u64) {
        let new = self.waiting();
        let Some((rehearsed, took)) = &mut self.rehearsed else {
            return;
        };
        let mut due = false;
        for (index, (times, new)) in rehearsed.iter_mut().zip(new).enumerate() {
            let most = if index == 0 { 1 } else { TIMES };
            if new > 0 && *times < most {
                *times += 1;
                due = true;
            }
        }
        if !due
            || *took > LONGEST
            || channels == 0
            || self.graph.has_blocking_media()
            || !crate::process::rehearsing()
        {
            return;
        }
        let (before, began) = (*took, Instant::now());
        let own = [crate::process::place(self), crate::process::place(data)];
        loop {
            let waiting = self.waiting();
            let whole = crate::process::rehearse("what this renderer was given", &own, &mut || {
                // What was handed over meanwhile may lack its contents.
                if self.waiting() != waiting {
                    crate::process::torn();
                }
                // The copy has no other threads. The sound is the same without.
                std::mem::forget(self.pool.take());
                self.rehearsed = None;
                let mut sound = 0xcbf2_9ce4_8422_2325_u64;
                for callback in 0..CALLBACKS {
                    let frames = data.len() / channels * callback;
                    let later = frames as u64 * 1_000_000_000 / u64::from(self.graph.sample_rate());
                    self.process_interleaved_at(data, channels, now_ns + later);
                    for sample in data.iter() {
                        sound = (sound ^ u64::from(sample.to_bits())).wrapping_mul(0x100_0000_01b3);
                    }
                }
                sound
            });
            let took = before + began.elapsed();
            if whole || took > LONGEST {
                self.rehearsed = self.rehearsed.map(|(times, _)| (times, took));
                return;
            }
        }
    }

    /// How much waits in each queue. The first graph never does, but is new.
    fn waiting(&self) -> [usize; KINDS] {
        [
            1,
            self.graphs.slots(),
            self.sequencers.slots(),
            self.sessions.slots(),
            self.scene_clocks.slots(),
            self.session_mix.slots(),
            self.captures.slots(),
            self.commands.slots(),
            self.recovery.slots(),
            self.live_midi.slots(),
        ]
    }
}
