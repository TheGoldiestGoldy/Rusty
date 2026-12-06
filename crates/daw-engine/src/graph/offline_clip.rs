// SPDX-License-Identifier: GPL-3.0-or-later

use std::{io, path::PathBuf};

use crate::{
    drum_rack::hermite,
    media::{AssetId, BlockingReader, StreamedAsset},
};

use super::{LaneClipPlacement, StereoFrame};

const WINDOW_FRAMES: u64 = 8192;

#[derive(Debug)]
struct DecodeWindow {
    start: u64,
    len: usize,
    frames: Box<[StereoFrame]>,
}

impl DecodeWindow {
    fn new() -> Self {
        Self {
            start: 0,
            len: 0,
            frames: vec![StereoFrame::ZERO; WINDOW_FRAMES as usize].into_boxed_slice(),
        }
    }

    fn read(&mut self, frame: u64, reader: &mut BlockingReader) -> io::Result<StereoFrame> {
        let start = frame / WINDOW_FRAMES * WINDOW_FRAMES;
        if self.len == 0 || self.start != start {
            self.len = reader.read_at(start, &mut self.frames)?;
            self.start = start;
        }
        let offset = (frame - start) as usize;
        self.frames[..self.len].get(offset).copied().ok_or_else(|| {
            io::Error::new(io::ErrorKind::UnexpectedEof, "short export media window")
        })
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

    pub(super) fn scratch_bytes(&self) -> usize {
        std::mem::size_of_val(self.playback.frames.as_ref())
            + std::mem::size_of_val(self.seam.frames.as_ref())
            + self.reader.scratch_bytes()
    }

    pub(super) fn sample(&mut self, position: u64, seam: bool) -> StereoFrame {
        if self.error.is_some() {
            return StereoFrame::ZERO;
        }
        let Some(source) = self.placement.source_position(self.frames, position) else {
            return StereoFrame::ZERO;
        };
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
            self.placement.play.rate,
        ) {
            Ok(frame) => self.placement.apply_envelope(frame, position),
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
    rate: f64,
) -> io::Result<StereoFrame> {
    let floor = position.floor();
    let index = floor as u64;
    if rate == 1.0 {
        return window.read(index, reader);
    }
    let mut at = |index: Option<u64>| match index.filter(|&index| index < frames) {
        Some(index) => window.read(index, reader),
        None => Ok(StereoFrame::ZERO),
    };
    let a = at(index.checked_sub(1))?;
    let b = at(Some(index))?;
    let c = at(index.checked_add(1))?;
    let d = at(index.checked_add(2))?;
    let t = (position - floor) as f32;
    Ok(StereoFrame {
        left: hermite(a.left, b.left, c.left, d.left, t),
        right: hermite(a.right, b.right, c.right, d.right, t),
    })
}
