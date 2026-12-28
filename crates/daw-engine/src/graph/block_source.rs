// SPDX-License-Identifier: GPL-3.0-or-later
//! Block reads of a node's own sound, equal to [`Source::sample`] per frame.

use super::{
    ClipLane, CrossfadeGain, LaneClip, LaneClipSource, MAX_BLOCK, Source, StereoFrame,
    envelope_gain, hybrid::Pages,
};

impl Source {
    /// [`Self::sample`] for each frame of `out`, from `position` on. `out`
    /// must be silent on entry.
    pub(super) fn render(&mut self, position: u64, sample_rate: u32, out: &mut [StereoFrame]) {
        match self {
            Self::Silence | Self::RackMidi(_) => {}
            Self::Samples {
                frames,
                start_frame,
            } => {
                let before = start_frame.saturating_sub(position).min(out.len() as u64) as usize;
                let out = &mut out[before..];
                let from = usize::try_from(position.saturating_sub(*start_frame));
                if let Some(audio) = from.ok().and_then(|from| frames.get(from..)) {
                    let len = audio.len().min(out.len());
                    out[..len].copy_from_slice(&audio[..len]);
                }
            }
            Self::ClipLane(lane) => lane.render(position, out),
            Self::SoundFont { instrument } => {
                let (mut left, mut right) = ([0.0; MAX_BLOCK], [0.0; MAX_BLOCK]);
                let len = out.len();
                let (left, right) = (&mut left[..len], &mut right[..len]);
                instrument.render(left, right);
                for (frame, (&left, &right)) in out.iter_mut().zip(left.iter().zip(right.iter())) {
                    *frame = StereoFrame { left, right };
                }
            }
            _ => {
                for (at, out) in out.iter_mut().enumerate() {
                    *out = self.sample(position + at as u64, sample_rate);
                }
            }
        }
    }
}

impl ClipLane {
    fn render(&mut self, position: u64, out: &mut [StereoFrame]) {
        let mut done = 0;
        while done < out.len() {
            let at = position.saturating_add(done as u64);
            let left = out.len() - done;
            let mut run = self.frames_to_seam(at).min(left as u64);
            if run == 0 {
                out[done] = self.sample(at);
                done += 1;
                continue;
            }
            if self.prefetch.is_some() {
                run = run.min(Pages::run_from(at));
            }
            let out = &mut out[done..done + run as usize];
            let ready = |pages: &std::sync::Arc<Pages>| pages.read(at, out);
            if self.prefetch.as_ref().is_some_and(ready) {
                self.skip_to(at);
                self.last_position = at + (run - 1);
            } else {
                self.render_outside_seam(at, out);
            }
            done += run as usize;
        }
    }

    /// Leave behind the clips that ended by `position`.
    fn skip_to(&mut self, position: u64) {
        if position < self.last_position {
            self.cursor = 0; // Seek or loop back: rescan once.
        }
        while self.cursor < self.clips.len() && self.max_end[self.cursor] <= position {
            self.cursor += 1;
        }
    }

    /// Frames from `position` that need no loop-seam handling. 0 inside the
    /// fade, and on the frame just after the loop wrapped.
    fn frames_to_seam(&self, position: u64) -> u64 {
        let Some(seam) = self.seam else {
            return u64::MAX;
        };
        if position == seam.start && self.last_position == seam.end.saturating_sub(1) {
            return 0;
        }
        if position >= seam.end {
            return u64::MAX;
        }
        seam.end
            .saturating_sub(seam.frames)
            .saturating_sub(position)
    }

    /// `sample_tracked` for consecutive frames, one clip at a time. Clips
    /// share no state and are added in lane order, as frame by frame.
    pub(super) fn render_outside_seam(&mut self, position: u64, out: &mut [StereoFrame]) {
        let end = position.saturating_add(out.len() as u64);
        self.skip_to(position);
        if self.cued_block != self.block {
            self.cued_block = self.block;
            self.cue_upcoming_warps(position);
        }
        for index in self.cursor..self.clips.len() {
            let placement = self.clips[index].placement();
            if placement.start_frame >= end {
                break;
            }
            let from = placement.start_frame.max(position);
            let to = placement.end_frame.min(end);
            if from >= to {
                continue;
            }
            let out = &mut out[(from - position) as usize..(to - position) as usize];
            let fade = &self.gains[index];
            match &mut self.clips[index] {
                LaneClipSource::Resident(clip) if fade.is_unity() && clip.play.is_plain() => {
                    clip.add_plain(from, out);
                }
                clip => {
                    for (offset, out) in out.iter_mut().enumerate() {
                        let at = from + offset as u64;
                        let sample = clip.sample(at, self.block, false);
                        out.add(sample.scaled(fade.gain(at)));
                    }
                }
            }
        }
        self.last_position = end - 1;
    }
}

impl CrossfadeGain {
    fn is_unity(&self) -> bool {
        self.in_len == 0 && self.out_len == 0
    }
}

impl LaneClip {
    /// Add an unstretched forward clip. Every frame lies inside the clip.
    /// Between the fades the envelope is exactly the clip gain.
    fn add_plain(&self, position: u64, out: &mut [StereoFrame]) {
        let length = self.end_frame.saturating_sub(self.start_frame);
        let first = position - self.start_frame;
        let last = first + out.len() as u64;
        let body = self.fade_in_frames.clamp(first, last);
        let body_end = length
            .saturating_sub(self.fade_out_frames)
            .clamp(body, last);
        let (head, rest) = out.split_at_mut((body - first) as usize);
        let (middle, tail) = rest.split_at_mut((body_end - body) as usize);
        for (at, out) in head.iter_mut().enumerate() {
            out.add(self.sample(position + at as u64));
        }
        let audio = body
            .checked_add(self.source_offset_frames)
            .and_then(|at| usize::try_from(at).ok())
            .and_then(|at| self.frames.get(at..))
            .unwrap_or(&[]);
        let gain = envelope_gain(self.gain, 0, 0, 0, 0);
        for (out, frame) in middle.iter_mut().zip(audio) {
            out.add(frame.scaled(gain));
        }
        for (at, out) in tail.iter_mut().enumerate() {
            out.add(self.sample(self.start_frame + body_end + at as u64));
        }
    }
}
