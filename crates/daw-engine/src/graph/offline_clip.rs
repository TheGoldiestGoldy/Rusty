// SPDX-License-Identifier: GPL-3.0-or-later

use std::{io, path::PathBuf};

use crate::{
    drum_rack::hermite,
    media::{AssetId, BlockingReader, StreamedAsset},
};

use super::{ClipPlayback, LaneClipPlacement, StereoFrame};

const WINDOW_FRAMES: u64 = 8192;

#[derive(Debug)]
struct DecodeWindow {
    start: u64,
    len: usize,
    frames: Box<[StereoFrame]>,
    #[cfg(test)]
    refills: usize,
}

impl DecodeWindow {
    fn new() -> Self {
        Self {
            start: 0,
            len: 0,
            frames: vec![StereoFrame::ZERO; WINDOW_FRAMES as usize].into_boxed_slice(),
            #[cfg(test)]
            refills: 0,
        }
    }

    fn cover(
        &mut self,
        first: u64,
        last: u64,
        play: ClipPlayback,
        reader: &mut BlockingReader,
    ) -> io::Result<()> {
        if first >= self.start && last - self.start < self.len as u64 {
            return Ok(());
        }
        // A varispeed window covers all valid taps together, even across a
        // cache block boundary. Extend it in the playback direction so the
        // next interpolated sample normally uses those same decoded frames.
        let start = if play.rate == 1.0 {
            first / WINDOW_FRAMES * WINDOW_FRAMES
        } else if play.reversed {
            last.saturating_sub(WINDOW_FRAMES - 1)
        } else {
            first
        };
        let len = reader.read_at(start, &mut self.frames)?;
        if last - start >= len as u64 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "short export media window",
            ));
        }
        self.start = start;
        self.len = len;
        #[cfg(test)]
        {
            self.refills += 1;
        }
        Ok(())
    }

    fn frame(&self, frame: u64) -> StereoFrame {
        self.frames[(frame - self.start) as usize]
    }
}

/// A checked disk source for offline Arrangement rendering. The engine's
/// realtime entry points reject graphs containing this source.
#[derive(Debug)]
pub struct OfflineLaneClip {
    pub(super) placement: LaneClipPlacement,
    pub(super) asset_id: AssetId,
    source: PathBuf,
    frames: u64,
    reader: BlockingReader,
    playback: DecodeWindow,
    // At a loop seam the other position may be far away in the file. Keeping
    // it in a separate window avoids re-reading both positions per frame.
    seam: DecodeWindow,
    error: Option<io::Error>,
}

impl OfflineLaneClip {
    pub fn new(
        placement: LaneClipPlacement,
        asset: &StreamedAsset,
        source: PathBuf,
    ) -> io::Result<Self> {
        Ok(Self {
            placement,
            asset_id: asset.id,
            source,
            frames: asset.source_frame_count(),
            reader: asset.blocking_reader()?,
            playback: DecodeWindow::new(),
            seam: DecodeWindow::new(),
            error: None,
        })
    }

    pub(super) fn error(&self) -> Option<&io::Error> {
        self.error.as_ref()
    }

    pub(crate) fn scratch_bytes(&self) -> usize {
        std::mem::size_of_val(self.playback.frames.as_ref())
            + std::mem::size_of_val(self.seam.frames.as_ref())
            + self.reader.scratch_bytes()
    }

    pub(crate) fn begin_session_loop(&mut self, frame: u64, length: u64) {
        self.placement.start_frame = frame;
        self.placement.end_frame = frame.saturating_add(length.max(1));
    }

    pub(crate) fn sample_session_loop(&mut self, frame: u64) -> StereoFrame {
        let clip = self.placement;
        let length = clip.end_frame.saturating_sub(clip.start_frame).max(1);
        let Some(offset) = frame.checked_sub(clip.start_frame) else {
            return StereoFrame::ZERO;
        };
        let local = offset % length;
        let Some(position) = crate::graph::clip_source_position(
            self.frames,
            clip.source_offset_frames,
            local,
            length,
            clip.play,
        ) else {
            return StereoFrame::ZERO;
        };
        let playable = ((self.frames.saturating_sub(clip.source_offset_frames) as f64)
            / clip.play.rate)
            .ceil() as u64;
        let value = self.read_at(position, false);
        value.scaled(crate::graph::envelope_gain(
            clip.gain,
            local,
            length.min(playable),
            clip.fade_in_frames,
            clip.fade_out_frames,
        ))
    }

    pub(super) fn sample(&mut self, position: u64, seam: bool) -> StereoFrame {
        if self.error.is_some() {
            return StereoFrame::ZERO;
        }
        let Some(source) = self.placement.source_position(self.frames, position) else {
            return StereoFrame::ZERO;
        };
        let frame = self.read_at(source, seam);
        self.placement.apply_envelope(frame, position)
    }

    fn read_at(&mut self, source: f64, seam: bool) -> StereoFrame {
        if self.error.is_some() {
            return StereoFrame::ZERO;
        }
        let window = if seam {
            &mut self.seam
        } else {
            &mut self.playback
        };
        match read_sample(
            &mut self.reader,
            window,
            self.frames,
            source,
            self.placement.play,
        ) {
            Ok(frame) => frame,
            Err(error) => {
                self.error = Some(io::Error::new(
                    error.kind(),
                    format!("Read export media {}: {error}", self.source.display()),
                ));
                StereoFrame::ZERO
            }
        }
    }
}

fn read_sample(
    reader: &mut BlockingReader,
    window: &mut DecodeWindow,
    frames: u64,
    position: f64,
    play: ClipPlayback,
) -> io::Result<StereoFrame> {
    let floor = position.floor();
    let index = floor as u64;
    if play.rate == 1.0 {
        window.cover(index, index, play, reader)?;
        return Ok(window.frame(index));
    }
    let first = index.saturating_sub(1);
    let last = index.saturating_add(2).min(frames - 1);
    window.cover(first, last, play, reader)?;
    let at = |index: Option<u64>| {
        index
            .filter(|&index| index < frames)
            .map_or(StereoFrame::ZERO, |index| window.frame(index))
    };
    let a = at(index.checked_sub(1));
    let b = at(Some(index));
    let c = at(index.checked_add(1));
    let d = at(index.checked_add(2));
    let t = (position - floor) as f32;
    Ok(StereoFrame {
        left: hermite(a.left, b.left, c.left, d.left, t),
        right: hermite(a.right, b.right, c.right, d.right, t),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        audio_file::decode_to_source,
        drum_rack::read_interpolated,
        graph::Source,
        media::{AudioAsset, MediaLoader},
    };

    #[test]
    fn varispeed_crosses_windows_with_resident_pcm_and_bounded_refills() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let root = std::env::temp_dir().join(format!("rusty-offline-lane-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let fixture = Fixture(root);
        let source = fixture.0.join("source.wav");
        let rate = 48_000;
        let frames = 3 * WINDOW_FRAMES;
        let mut wav = hound::WavWriter::create(
            &source,
            hound::WavSpec {
                channels: 2,
                sample_rate: rate,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for frame in 0..frames {
            wav.write_sample((frame * 71) as i16).unwrap();
            wav.write_sample((frame * 53 + 13_577) as i16).unwrap();
        }
        wav.finalize().unwrap();
        let Source::Samples {
            frames: resident, ..
        } = decode_to_source(&source, rate, 0).unwrap()
        else {
            panic!("expected resident source");
        };
        let mut loader = MediaLoader::new(fixture.0.join("cache"), true).with_resident_threshold(0);
        let asset = loader.load(&source, rate).unwrap();
        let AudioAsset::Streamed(asset) = asset.as_ref() else {
            panic!("expected streamed source")
        };

        let last_half_frame = 2 * (frames - 1);
        for reversed in [false, true] {
            let play = ClipPlayback::new(reversed, 0.5);
            let mut reader = asset.blocking_reader().unwrap();
            let mut window = DecodeWindow::new();
            for frame in 0..=last_half_frame {
                let half_frame = if reversed {
                    last_half_frame - frame
                } else {
                    frame
                };
                let position = half_frame as f64 * play.rate;
                let actual = read_sample(&mut reader, &mut window, frames, position, play).unwrap();
                let expected = read_interpolated(&resident, position);
                assert_eq!(actual.left.to_bits(), expected.left.to_bits(), "{position}");
                assert_eq!(
                    actual.right.to_bits(),
                    expected.right.to_bits(),
                    "{position}"
                );
            }
            // Three cache blocks with up to three interpolator taps of overlap.
            eprintln!(
                "varispeed reversed={reversed} decoded_window_refills={}",
                window.refills
            );
            assert!(
                window.refills <= 4,
                "refills={} reversed={reversed}",
                window.refills
            );
        }
    }
}
