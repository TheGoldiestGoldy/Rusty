// SPDX-License-Identifier: GPL-3.0-or-later
//! Prepared seeks for warped clips. A seek target is unknown until its command
//! arrives, so the engine keeps playing where it is while each voice at the
//! target renders its entry into the seam buffer, then jumps. The seam buffer
//! is shared with the loop start; a seek borrows it and gives it back.
//!
//! The [`WarpedLaneClip`] half runs in the audio callback: atomics only. The
//! [`Work`] half runs on the workers.

use std::sync::atomic::Ordering;

use super::{
    CHUNK, GENERATION_SHIFT, KNOT_RATIO, LEAD_FRAMES, POSITION_MASK, RING_FRAMES, SEAM_FRAMES,
    Shared, WarpMode, WarpedLaneClip, Work, compensation_frames, next_generation, pack,
    prime_adapter,
};

/// Seam frames a seek prepares. The worker carries on from the seam's own
/// stretcher, so they only bridge the time until it notices the jump.
const SEEK_SEAM_FRAMES: usize = 2048;

/// Who the seam buffer is working for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SeamUse {
    /// The loop start, or nothing.
    #[default]
    Loop,
    /// A seek that has not happened yet.
    SeekPending,
    /// A seek that has happened; the buffer may still be playing.
    SeekDone,
}

/// Where the seam's stretcher stands after filling the seam buffer.
#[derive(Clone, Copy)]
pub(super) struct SeamStream {
    target: u64,
    frames: usize,
    next_quantum: i128,
    speed: f64,
}

impl WarpedLaneClip {
    /// The clip-relative frame a seek to `target` enters this clip at, if it
    /// lands inside the clip or too close before it to restart in time.
    fn seek_entry(&self, target: u64) -> Option<u64> {
        let start = self.placement.start_frame;
        if target < start {
            return (start - target < LEAD_FRAMES && self.length() > 0).then_some(0);
        }
        (target < self.placement.end_frame).then(|| target - start)
    }

    fn seam_targets(&self, relative: u64) -> bool {
        let seam = self.job.shared.seam_request.load(Ordering::Acquire);
        seam >> GENERATION_SHIFT != 0 && seam & POSITION_MASK == relative
    }

    /// The generation of a seam that is ready to play from `relative`.
    pub(super) fn ready_seam(&self, relative: u64) -> Option<u64> {
        let shared = &self.job.shared;
        let seam = shared.seam_request.load(Ordering::Acquire) >> GENERATION_SHIFT;
        let ready = shared.seam_ready.load(Ordering::Acquire);
        (self.seam_targets(relative)
            && ready >> GENERATION_SHIFT == seam
            && ready & POSITION_MASK > 0)
            .then_some(seam)
    }

    /// Whether the main ring is far enough ahead to play without the seam.
    fn main_ring_ahead(&self) -> bool {
        let produced = self.job.shared.produced.load(Ordering::Acquire);
        let needed = (self.published + LEAD_FRAMES / 2).min(self.length());
        produced >> GENERATION_SHIFT == self.generation && produced & POSITION_MASK >= needed
    }

    pub(super) fn request_seam(&mut self, target: u64, frames: usize) {
        self.seam_generation = next_generation(self.seam_generation);
        self.job
            .shared
            .seam_frames
            .store(frames as u64, Ordering::Relaxed);
        self.job
            .shared
            .seam_request
            .store(pack(self.seam_generation, target), Ordering::Release);
    }

    /// Prepares this voice for a seek to `target` and reports whether it can
    /// start there without a gap. Call once per callback until it is ready.
    /// With `wrap_near`, a prepared loop entry is kept for the coming wrap.
    pub(in crate::graph) fn prepare_seek(&mut self, target: u64, wrap_near: bool) -> bool {
        let Some(relative) = self.seek_entry(target) else {
            return true;
        };
        // An export waits for its worker, and a failed voice stays silent.
        if self.mode == WarpMode::Offline || self.worker_failed() {
            return true;
        }
        if !self.seam_targets(relative) {
            // The loop is about to need its entry, or the last jump may still
            // be playing from the seam buffer.
            if (wrap_near && self.loop_target.is_some())
                || (self.seam_window.is_some() && !self.main_ring_ahead())
            {
                return false;
            }
            self.seam_window = None;
            self.request_seam(relative, SEEK_SEAM_FRAMES);
        }
        self.seam_use = SeamUse::SeekPending;
        self.ready_seam(relative).is_some()
    }

    /// The transport now stands at `target`. A voice without a ready seam
    /// restarts at once, so a stopped transport has it ready before Play.
    pub(in crate::graph) fn seek_to(&mut self, target: u64) {
        let start = self.placement.start_frame;
        match self.seek_entry(target) {
            None => self.return_seam_to_loop(),
            Some(relative) => {
                if self.seam_use == SeamUse::SeekPending {
                    self.seam_use = SeamUse::SeekDone;
                }
                if target < start {
                    self.cue_start();
                } else if self.expected_position != target && self.ready_seam(relative).is_none() {
                    self.seam_window = None;
                    self.request_restart(relative);
                    self.expected_position = target;
                    // Unfinished seam work would only delay the restart.
                    if self.seam_use == SeamUse::SeekDone {
                        self.request_seam(self.length(), 0);
                    }
                }
            }
        }
    }

    /// Gives the seam buffer back once the main ring can carry on alone.
    pub(super) fn finish_seek(&mut self) {
        if self.seam_use == SeamUse::SeekDone && self.main_ring_ahead() {
            self.return_seam_to_loop();
        }
    }

    fn return_seam_to_loop(&mut self) {
        if self.seam_use == SeamUse::Loop {
            return;
        }
        self.seam_use = SeamUse::Loop;
        self.seam_window = None;
        // Without a loop, an empty request retires the short seek seam.
        match self.loop_target {
            Some(target) => self.request_seam(target, SEAM_FRAMES),
            None => self.request_seam(self.length(), 0),
        }
    }
}

impl Work {
    /// Fills the seam buffer for `target` (clip-relative). Leaves it not ready
    /// when the target is past the clip or the standby cannot start.
    pub(super) fn prime_seam(&mut self, shared: &Shared, generation: u64, target: u64) {
        self.seam_stream = None;
        shared
            .seam_ready
            .store(pack(generation, 0), Ordering::Release);
        let wanted = shared.seam_frames.load(Ordering::Relaxed);
        let count = wanted
            .min(SEAM_FRAMES as u64)
            .min(self.geometry.length.saturating_sub(target)) as usize;
        if count == 0 {
            return;
        }
        let first = self.timeline_source(target);
        let speed = self
            .geometry
            .map
            .as_ref()
            .map_or(self.geometry.params.speed, |map| {
                map.speed_for_quantum(i128::from(target))
            });
        let skip = compensation_frames(&self.seam_adapter, speed);
        let mut params = self.geometry.params;
        params.speed = speed;
        if !prime_adapter(
            &mut self.seam_adapter,
            &mut self.source,
            params,
            skip,
            first,
            &mut self.left,
            &mut self.right,
        ) {
            return;
        }
        let resets = self.seam_adapter.resets();
        let mut next_quantum =
            i128::from(target) + self.seam_adapter.pending_output_frames() as i128;
        let mut steady = true;
        let mut done = 0;
        while done < count {
            let n = CHUNK.min(count - done);
            if let Some(map) = self.geometry.map.as_ref() {
                let _ = self.seam_adapter.render_scheduled(
                    &mut [&mut self.left[..n], &mut self.right[..n]],
                    |_| {
                        let scheduled = map.speed_for_quantum(next_quantum);
                        steady &= (scheduled / speed - 1.0).abs() <= KNOT_RATIO;
                        next_quantum += daw_stretch::QUANTUM as i128;
                        scheduled
                    },
                    |start, out| self.source.read(start, out),
                );
            } else {
                let _ = self.seam_adapter.render(
                    &mut [&mut self.left[..n], &mut self.right[..n]],
                    |start, out| self.source.read(start, out),
                );
            }
            if self.source.failed() {
                return;
            }
            if self.seam_adapter.resets() != resets {
                return;
            }
            self.source.mix_attacks(
                target + done as u64,
                &mut self.left[..n],
                &mut self.right[..n],
            );
            for i in 0..n {
                let bits =
                    (u64::from(self.left[i].to_bits()) << 32) | u64::from(self.right[i].to_bits());
                shared.seam_ring[done + i].store(bits, Ordering::Relaxed);
            }
            done += n;
        }
        shared
            .seam_ready
            .store(pack(generation, count as u64), Ordering::Release);
        // Past a speed knot the main stream crossfades and this one does not.
        self.seam_stream = steady.then_some(SeamStream {
            target,
            frames: count,
            next_quantum,
            speed,
        });
    }

    /// Continues the main stream from the seam's stretcher after a jump to the
    /// seam's target, instead of priming a second time. The result has the same
    /// bits as a restart there.
    pub(super) fn continue_seam(&mut self, shared: &Shared) -> bool {
        let Some(seam) = self.seam_stream.take() else {
            return false;
        };
        if seam.target != self.write {
            self.seam_stream = Some(seam);
            return false;
        }
        for i in 0..seam.frames {
            let bits = shared.seam_ring[i].load(Ordering::Relaxed);
            shared.ring[(seam.target as usize + i) % RING_FRAMES].store(bits, Ordering::Relaxed);
        }
        std::mem::swap(&mut self.adapter, &mut self.seam_adapter);
        self.fade = None;
        self.resets = self.adapter.resets();
        self.reset_streak = 0;
        self.primed_speed = seam.speed;
        self.scheduled_quantum_output = seam.next_quantum;
        self.write = seam.target + seam.frames as u64;
        shared
            .produced
            .store(pack(self.generation, self.write), Ordering::Release);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use super::super::{
        TEST_LOCK, WarpMapPoint, WarpMode, WarpParams, WarpPlaybackMap, WarpedLaneClip, lock,
        tests::{burst_source, placement},
    };
    use super::*;

    fn wait(mut ready: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !ready() {
            assert!(std::time::Instant::now() < deadline, "never became ready");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A seek borrows the seam buffer. The next loop wrap must still find its
    /// own entry prepared, also when the loop changed during the seek.
    #[test]
    fn a_seek_gives_the_seam_back_to_the_loop() {
        let _serial = lock(&TEST_LOCK);
        let mut voice = WarpedLaneClip::new(
            placement(0, 60_000, 0),
            Arc::clone(&burst_source(80_000, 20_000)),
            48_000,
            WarpParams {
                speed: 1.0,
                semitones: 0.0,
                accurate_pitch: false,
                seed: 1,
                tonality_hz: 0.0,
            },
            WarpMode::Realtime,
            0,
        )
        .unwrap();
        voice.prepare_jump_to(2_000);
        wait(|| voice.ready_seam(2_000).is_some());
        wait(|| voice.prepare_seek(30_000, false));
        voice.prepare_jump_to(4_000);
        assert!(voice.ready_seam(30_000).is_some(), "the loop took the seam");

        voice.seek_to(30_000);
        let before = voice.underruns();
        let mut position = 30_000;
        wait(|| {
            for _ in 0..128 {
                voice.sample(position, position / 128);
                position += 1;
            }
            voice.ready_seam(4_000).is_some()
        });
        assert_eq!(voice.underruns(), before, "giving the seam back left a gap");
        assert_eq!(voice.seam_use, SeamUse::Loop);

        // A seek away from the clip gives it back at once.
        wait(|| voice.prepare_seek(10_000, false));
        voice.seek_to(500_000);
        assert!(voice.seam_targets(4_000));
    }

    /// After a prepared jump the worker carries on from the seam's stretcher.
    /// Past the seam buffer that must sound exactly like a restart, with a
    /// plain speed and with a map whose speed changes later on.
    #[test]
    fn carrying_on_from_the_seam_matches_a_restart() {
        let _serial = lock(&TEST_LOCK);
        let point = |output_frame, source_frame| WarpMapPoint {
            output_frame,
            source_frame,
        };
        let map = WarpPlaybackMap::new(vec![
            point(0, 0),
            point(30_000, 24_000),
            point(60_000, 66_000),
        ])
        .unwrap();
        let source = burst_source(80_000, 20_000);
        for map in [None, Some(Arc::new(map))] {
            // The second target has the speed change inside the seam buffer.
            for target in [19_077, 29_000] {
                let build = |playhead| {
                    let params = WarpParams {
                        speed: 0.8,
                        semitones: 3.0,
                        accurate_pitch: false,
                        seed: 1,
                        tonality_hz: 0.0,
                    };
                    let source = Arc::clone(&source);
                    let place = placement(0, 60_000, 0);
                    let mode = WarpMode::Realtime;
                    match &map {
                        None => WarpedLaneClip::new(place, source, 48_000, params, mode, playhead),
                        Some(map) => WarpedLaneClip::new_mapped(
                            place,
                            source,
                            48_000,
                            params,
                            mode,
                            playhead,
                            Arc::clone(map),
                        ),
                    }
                    .unwrap()
                };
                let play = |voice: &mut WarpedLaneClip| -> Vec<(u32, u32)> {
                    let mut out = Vec::new();
                    for position in target..target + 12_000 {
                        if position % 256 == 0 {
                            wait(|| voice.main_ring_ahead() || position == target);
                        }
                        let frame = voice.sample(position, position / 128);
                        out.push((frame.left.to_bits(), frame.right.to_bits()));
                    }
                    assert_eq!(voice.underruns(), 0);
                    out
                };
                let want = play(&mut build(target));
                let mut voice = build(0);
                wait(|| voice.prepare_seek(target, false));
                let steady = lock(&voice.job.work).seam_stream.is_some();
                assert_eq!(steady, map.is_none() || target != 29_000);
                voice.seek_to(target);
                let got = play(&mut voice);
                // A seam does not crossfade at a speed change; a restart does.
                let from = if steady { 0 } else { SEEK_SEAM_FRAMES };
                assert!(got[from..] == want[from..], "differs after {target}");
            }
        }
    }
}
