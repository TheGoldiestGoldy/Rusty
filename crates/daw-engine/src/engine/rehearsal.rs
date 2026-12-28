// SPDX-License-Identifier: GPL-3.0-or-later
//! In tests, whether the engine process could play what a renderer was just
//! given (see `process::audit`).

use super::RenderEngine;

/// Kinds of hand-over: each queue, and the first graph.
const KINDS: usize = 9;
/// Rehearsals of one kind for one renderer.
const TIMES: u8 = 3;
/// Callbacks to play on after the hand-over.
const CALLBACKS: usize = 9;

/// How often each kind was rehearsed. `None` when the renderer's first graph
/// is not shared, so that it only ever plays in the app.
pub(super) type Rehearsed = Option<[u8; KINDS]>;

impl RenderEngine {
    /// Call before a callback of the live renderer.
    pub(super) fn rehearse(&mut self, data: &mut [f32], channels: usize, now_ns: u64) {
        let new = [
            true,
            !self.graphs.is_empty(),
            !self.sequencers.is_empty(),
            !self.sessions.is_empty(),
            !self.scene_clocks.is_empty(),
            !self.session_mix.is_empty(),
            !self.captures.is_empty(),
            !self.commands.is_empty(),
            !self.live_midi.is_empty(),
        ];
        let Some(rehearsed) = &mut self.rehearsed else {
            return;
        };
        let mut due = false;
        for (index, (times, new)) in rehearsed.iter_mut().zip(new).enumerate() {
            let most = if index == 0 { 1 } else { TIMES };
            if new && *times < most {
                *times += 1;
                due = true;
            }
        }
        if !due || channels == 0 || self.graph.has_blocking_media() || !crate::process::rehearsing()
        {
            return;
        }
        let own = [&raw const *self as usize, data.as_ptr() as usize];
        crate::process::rehearse("what this renderer was given", &own, &mut || {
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
    }
}
