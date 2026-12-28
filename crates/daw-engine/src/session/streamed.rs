// SPDX-License-Identifier: GPL-3.0-or-later

use std::hash::{Hash, Hasher};
use std::io;
use std::sync::Arc;

use crate::graph::{LaneClipPlacement, StereoFrame, clip_source_position, envelope_gain};
use crate::media::{
    AssetId, Direction, FrameStatus, MediaTransport, StreamedAsset, VoiceControl, VoiceReader,
};

/// A prepared source whose anchor and duration follow the Session clock.
#[derive(Debug)]
pub(super) struct StreamedLoop {
    asset_id: AssetId,
    placement: LaneClipPlacement,
    direction: Direction,
    voice: VoiceReader,
    _control: VoiceControl,
    start_frame: u64,
    loop_frames: u64,
    next_frame: Option<u64>,
    last_block: Option<u64>,
    primed: Option<u64>,
}

impl StreamedLoop {
    pub(super) fn app_work(&self) -> crate::graph::shared::AppWorkItem {
        self._control.app_work()
    }

    pub(super) fn account_windows(&self, memory: &mut crate::media::MediaMemory) {
        self.voice.account_windows(memory);
    }
    pub(super) fn new(
        asset: &Arc<StreamedAsset>,
        transport: &MediaTransport,
        placement: LaneClipPlacement,
    ) -> io::Result<Self> {
        let loop_frames = placement
            .end_frame
            .saturating_sub(placement.start_frame)
            .max(1);
        let frames = asset.source_frame_count();
        let position =
            source_position(placement, frames, 0, loop_frames).map_or(frames, |frame| frame as u64);
        let direction = if placement.play.reversed {
            Direction::Reverse
        } else {
            Direction::Forward
        };
        let (control, voice) = transport.create_voice(asset, position, direction)?;
        Ok(Self {
            asset_id: asset.id,
            placement,
            direction,
            voice,
            _control: control,
            start_frame: placement.start_frame,
            loop_frames,
            next_frame: None,
            last_block: None,
            primed: Some(position),
        })
    }

    pub(super) fn hash_content(&self, hasher: &mut impl Hasher) {
        self.asset_id.hash(hasher);
        let clip = self.placement;
        clip.source_offset_frames.hash(hasher);
        clip.gain.to_bits().hash(hasher);
        clip.fade_in_frames.hash(hasher);
        clip.fade_out_frames.hash(hasher);
        clip.play.reversed.hash(hasher);
        clip.play.rate.to_bits().hash(hasher);
    }

    /// Ask the reader for the exact start as soon as the queued launch's
    /// tempo and position are known. This also covers a reverse clip whose
    /// source start varies with the cycle's tempo.
    pub(super) fn prime(&mut self, length: u64) {
        self.prime_at(0, length);
    }

    pub(super) fn prime_at(&mut self, local: u64, length: u64) {
        let frames = self.voice.source_frames();
        let position = source_position(self.placement, frames, local, length)
            .map_or(frames, |frame| frame as u64);
        if self.primed != Some(position) {
            self.voice.restart(position, self.direction);
            self.primed = Some(position);
        }
    }

    pub(super) fn begin_cycle(&mut self, frame: u64, length: u64) {
        self.start_frame = frame;
        self.loop_frames = length;
        self.next_frame = None;
    }

    pub(super) fn sample(&mut self, frame: u64, block: u64) -> StereoFrame {
        let Some(offset) = frame.checked_sub(self.start_frame) else {
            return StereoFrame::ZERO;
        };
        let local = offset % self.loop_frames;
        let frames = self.voice.source_frames();
        let position = source_position(self.placement, frames, local, self.loop_frames);
        let anchor = position.map_or(frames, |frame| frame as u64);
        if local == 0 || self.next_frame.is_none() {
            // A fresh pass has clip-edge and Session gain ramps. Clear any
            // previous pass's recovery sample before reading this pass.
            if self.primed.take() != Some(anchor) {
                self.voice.restart(anchor, self.direction);
            }
        } else if self.next_frame != Some(frame) {
            self.voice.seek(anchor, self.direction);
        }
        self.next_frame = frame.checked_add(1);
        let position = position.unwrap_or(-1.0);
        if self.last_block != Some(block) {
            self.last_block = Some(block);
            self.voice.advance_to(position);
        }
        let clip = self.placement;
        let status = if clip.play.rate == 1.0 {
            self.voice.direct_frame_at(position)
        } else {
            self.voice.frame_at(position)
        };
        let pcm = match status {
            FrameStatus::Valid(frame)
            | FrameStatus::Unavailable(frame)
            | FrameStatus::OutOfRange(frame) => frame,
        };
        let playable = ((frames.saturating_sub(clip.source_offset_frames) as f64) / clip.play.rate)
            .ceil() as u64;
        pcm.scaled(envelope_gain(
            clip.gain,
            local,
            self.loop_frames.min(playable),
            clip.fade_in_frames,
            clip.fade_out_frames,
        ))
    }
}

fn source_position(
    placement: LaneClipPlacement,
    frames: u64,
    local: u64,
    length: u64,
) -> Option<f64> {
    clip_source_position(
        frames,
        placement.source_offset_frames,
        local,
        length,
        placement.play,
    )
}
