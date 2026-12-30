// SPDX-License-Identifier: GPL-3.0-or-later
//! Attach a take only to the graph its controller saw.

use super::{Ordering, RenderEngine, TrackCapture};

impl RenderEngine {
    fn retire_capture(&mut self) {
        if self.capture.as_ref().is_some_and(TrackCapture::stopped)
            && let Some(capture) = self.capture.take()
            && let Err(rtrb::PushError::Full(capture)) = self.retired_captures.push(capture)
        {
            // Never drop a producer on the callback. Retry at the next block.
            self.capture = Some(capture);
        }
    }

    pub(super) fn update_track_capture(&mut self) {
        self.retire_capture();
        if self.capture.is_some()
            || !self
                .captures
                .peek()
                .is_ok_and(|next| next.epoch <= self.epoch)
        {
            return;
        }
        // One slot, one attempt per block. A future graph keeps its command.
        let Ok(pending) = self.captures.pop() else {
            return;
        };
        if pending.epoch != self.epoch {
            pending.capture.cancel();
            if let Some((ticket, ..)) = pending.begin {
                self.telemetry
                    .session_recording_rejected
                    .fetch_max(ticket, Ordering::Release);
            }
        } else {
            // Takes bypass the command queue a seek waits in.
            self.finish_held_seek();
            if !pending.capture.stopped()
                && let Some((ticket, start_frame, count_in)) = pending.begin
                && !self.begin_session_recording(ticket, start_frame, count_in, true)
            {
                pending.capture.cancel();
            }
        }
        self.capture = Some(pending.capture);
        self.retire_capture();
    }
}
