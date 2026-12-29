// SPDX-License-Identifier: GPL-3.0-or-later

use std::io;
use std::sync::Arc;

use crate::media::{
    AssetId, Direction, FrameStatus, MediaTransport, SeamReader, StreamedAsset, VoiceControl,
    VoiceReader,
};

use daw_core::CrossfadeCurve;

use super::{ClipPlayback, LaneClip, StereoFrame, clip_source_position, envelope_gain};

/// Timeline placement and source edits shared by resident and streamed clips.
#[derive(Clone, Copy, Debug)]
pub struct LaneClipPlacement {
    pub start_frame: u64,
    pub end_frame: u64,
    pub source_offset_frames: u64,
    pub gain: f32,
    pub fade_in_frames: u64,
    pub fade_out_frames: u64,
    /// Incoming overlap fade against the previous clip on the lane, in frames.
    /// Zero disables the fade; [`u64::MAX`] covers the whole overlap.
    pub crossfade_frames: u64,
    pub crossfade_curve: CrossfadeCurve,
    pub play: ClipPlayback,
}

impl LaneClipPlacement {
    pub fn resident(self, frames: Arc<[StereoFrame]>) -> LaneClip {
        LaneClip {
            frames,
            start_frame: self.start_frame,
            end_frame: self.end_frame,
            source_offset_frames: self.source_offset_frames,
            gain: self.gain,
            fade_in_frames: self.fade_in_frames,
            fade_out_frames: self.fade_out_frames,
            crossfade_frames: self.crossfade_frames,
            crossfade_curve: self.crossfade_curve,
            play: self.play,
        }
    }

    /// Add the placement to the key that decides whether a live edit keeps the
    /// playing lane. An edit of a field the key leaves out is not heard, so
    /// the fields are named: a new one does not compile until it is handled.
    pub(super) fn hash_into(self, hasher: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        let Self {
            start_frame,
            end_frame,
            source_offset_frames,
            gain,
            fade_in_frames,
            fade_out_frames,
            crossfade_frames,
            crossfade_curve,
            play: ClipPlayback { reversed, rate },
        } = self;
        (start_frame, end_frame, source_offset_frames).hash(hasher);
        (gain.to_bits(), fade_in_frames, fade_out_frames).hash(hasher);
        (crossfade_frames, crossfade_curve as u8).hash(hasher);
        (reversed, rate.to_bits()).hash(hasher);
    }

    fn length(self) -> u64 {
        self.end_frame.saturating_sub(self.start_frame)
    }

    pub(super) fn source_position(self, frames: u64, position: u64) -> Option<f64> {
        let relative = position.checked_sub(self.start_frame)?;
        if relative >= self.length() {
            return None;
        }
        clip_source_position(
            frames,
            self.source_offset_frames,
            relative,
            self.length(),
            self.play,
        )
    }

    pub(super) fn apply_envelope(self, pcm: StereoFrame, position: u64) -> StereoFrame {
        pcm.scaled(envelope_gain(
            self.gain,
            position - self.start_frame,
            self.length(),
            self.fade_in_frames,
            self.fade_out_frames,
        ))
    }
}

/// One prepared Arrangement playback voice. Build and drop on the control
/// thread. The live graph keeps it until the existing graph retirement path
/// returns it, including while its old output participates in a live fade.
#[derive(Debug)]
pub struct StreamedLaneClip {
    pub(super) placement: LaneClipPlacement,
    pub(super) asset_id: AssetId,
    pub(super) loop_start: Option<u64>,
    voice: VoiceReader,
    _control: VoiceControl,
    seam: Option<SeamReader>,
    expected_position: u64,
    last_block: Option<u64>,
}

impl StreamedLaneClip {
    pub(super) fn is_shared(&self) -> bool {
        crate::process::is_shared(self)
            && self.voice.is_shared()
            && self.seam.as_ref().is_none_or(SeamReader::is_shared)
    }

    pub(super) fn app_work(&self) -> super::shared::AppWorkItem {
        self._control.app_work()
    }

    pub fn account_windows(&self, memory: &mut crate::media::MediaMemory) {
        self.voice.account_windows(memory);
        if let Some(seam) = &self.seam {
            seam.account_window(memory);
        }
    }
    pub fn new(
        placement: LaneClipPlacement,
        asset: &Arc<StreamedAsset>,
        transport: &MediaTransport,
        playhead: u64,
        loop_start: Option<u64>,
    ) -> io::Result<Self> {
        let frames = asset.source_frame_count();
        let direction = direction(placement.play);
        let (expected_position, position) = [playhead, placement.start_frame]
            .into_iter()
            .find_map(|timeline| {
                placement
                    .source_position(frames, timeline)
                    .map(|pcm| (timeline, pcm as u64))
            })
            .unwrap_or((placement.start_frame, frames));
        let (control, mut voice) = transport.create_voice(asset, position, direction)?;
        if let Some(clip_start) = placement.source_position(frames, placement.start_frame) {
            voice.prepare_position(asset, clip_start as u64, direction)?;
        }

        let mut seam = None;
        if let Some(wrap) = loop_start {
            if let Some(position) = placement.source_position(frames, wrap) {
                voice.prepare_position(asset, position as u64, direction)?;
            }
            // Only clips audible before the wrap can contribute to the seam.
            // Prepare from the nearest clip position when the clip ends just
            // before the wrap rather than continuing across it.
            let lookback =
                u64::from(asset.id.sample_rate.get()) * crate::engine::LOOP_SEAM_MS / 1000;
            let partner_end = wrap.min(placement.end_frame);
            if partner_end > placement.start_frame && partner_end > wrap.saturating_sub(lookback) {
                let partner_start = placement.start_frame.max(wrap.saturating_sub(lookback));
                let partner = (partner_start..partner_end)
                    .rev()
                    .find_map(|position| placement.source_position(frames, position));
                if let Some(partner) = partner {
                    let source_lookback = (lookback as f64 * placement.play.rate).ceil() as u64;
                    seam = Some(SeamReader::new(
                        asset,
                        partner as u64,
                        source_lookback.saturating_add(2),
                        direction,
                    )?);
                }
            }
        }

        Ok(Self {
            placement,
            asset_id: asset.id,
            loop_start,
            voice,
            _control: control,
            seam,
            expected_position,
            last_block: None,
        })
    }

    pub(super) fn sample(&mut self, position: u64, block: u64, wrapped: bool) -> StereoFrame {
        let source = self
            .placement
            .source_position(self.voice.source_frames(), position);
        if position != self.expected_position {
            if wrapped && self.loop_start == Some(position) {
                self.voice.wrap(
                    source.map_or(self.voice.source_frames(), |frame| frame as u64),
                    direction(self.placement.play),
                );
            } else {
                self.voice.seek(
                    source.map_or(self.voice.source_frames(), |frame| frame as u64),
                    direction(self.placement.play),
                );
            }
        }
        self.expected_position = position.saturating_add(1);

        let source = source.unwrap_or(-1.0);
        if self.last_block != Some(block) {
            self.last_block = Some(block);
            self.voice.advance_to(source);
        }
        let status = if self.placement.play.rate == 1.0 {
            self.voice.direct_frame_at(source)
        } else {
            self.voice.frame_at(source)
        };
        let pcm = match status {
            FrameStatus::Valid(frame)
            | FrameStatus::Unavailable(frame)
            | FrameStatus::OutOfRange(frame) => frame,
        };
        self.placement.apply_envelope(pcm, position)
    }

    pub(super) fn seam_sample(&self, position: u64) -> StereoFrame {
        let Some(seam) = &self.seam else {
            return StereoFrame::ZERO;
        };
        let Some(source) = self
            .placement
            .source_position(self.voice.source_frames(), position)
        else {
            return StereoFrame::ZERO;
        };
        let pcm = if self.placement.play.rate == 1.0 {
            seam.sample_direct(source as u64).0
        } else {
            seam.sample_interpolated(source).0
        };
        self.placement.apply_envelope(pcm, position)
    }
}

fn direction(play: ClipPlayback) -> Direction {
    if play.reversed {
        Direction::Reverse
    } else {
        Direction::Forward
    }
}
