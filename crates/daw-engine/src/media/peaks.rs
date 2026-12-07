// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::os::unix::fs::FileExt;

use crate::graph::StereoFrame;

use super::cache::{IO_BYTES, invalid_cache, read_pcm};

const HEADER_BYTES: u64 = 12;
const PEAK_BYTES: usize = 16;
pub(super) const BASE_FRAMES: usize = 256;
const MIP_RATIO: usize = 4;
const MAGIC: &[u8; 4] = b"RPK1";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Peak {
    pub left_min: f32,
    pub left_max: f32,
    pub right_min: f32,
    pub right_max: f32,
}

impl Peak {
    pub(super) fn from_frame(frame: StereoFrame) -> Self {
        let left = if frame.left.is_finite() {
            frame.left
        } else {
            0.0
        };
        let right = if frame.right.is_finite() {
            frame.right
        } else {
            0.0
        };
        Self {
            left_min: left,
            left_max: left,
            right_min: right,
            right_max: right,
        }
    }

    pub(super) fn combine(self, other: Self) -> Self {
        Self {
            left_min: self.left_min.min(other.left_min),
            left_max: self.left_max.max(other.left_max),
            right_min: self.right_min.min(other.right_min),
            right_max: self.right_max.max(other.right_max),
        }
    }

    fn write(self, output: &mut impl Write) -> io::Result<()> {
        let mut bytes = [0; PEAK_BYTES];
        for (sample, encoded) in [self.left_min, self.left_max, self.right_min, self.right_max]
            .into_iter()
            .zip(bytes.chunks_exact_mut(4))
        {
            encoded.copy_from_slice(&sample.to_le_bytes());
        }
        output.write_all(&bytes)
    }

    fn read(bytes: &[u8]) -> io::Result<Self> {
        let mut values = [0.0; 4];
        for (value, encoded) in values.iter_mut().zip(bytes.chunks_exact(4)) {
            *value = f32::from_le_bytes(encoded.try_into().expect("four-byte peak value"));
        }
        let [left_min, left_max, right_min, right_max] = values;
        if !values.into_iter().all(f32::is_finite) || left_min > left_max || right_min > right_max {
            return Err(invalid_cache("invalid peak extrema"));
        }
        Ok(Self {
            left_min,
            left_max,
            right_min,
            right_max,
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Level {
    offset: u64,
    count: u64,
}

fn layout(frames: u64) -> io::Result<(Vec<Level>, u64)> {
    if frames == 0 {
        return Err(invalid_cache("empty peak file"));
    }
    let mut count = frames.div_ceil(BASE_FRAMES as u64);
    let mut offset = HEADER_BYTES;
    let mut levels = Vec::new();
    loop {
        levels.push(Level { offset, count });
        offset = offset
            .checked_add(
                count
                    .checked_mul(PEAK_BYTES as u64)
                    .ok_or_else(|| invalid_cache("peak length overflow"))?,
            )
            .ok_or_else(|| invalid_cache("peak length overflow"))?;
        if count == 1 {
            return Ok((levels, offset));
        }
        count = count.div_ceil(MIP_RATIO as u64);
    }
}

/// Min/max pyramid. Read windows from the control/loader thread.
/// Reads use caller-provided storage and allocate no full-resolution PCM.
#[derive(Debug)]
pub struct PeakFile {
    storage: PeakStorage,
    levels: Vec<Level>,
}

#[derive(Debug)]
enum PeakStorage {
    Cache(File),
    Take(Box<[Peak]>),
}

impl PeakFile {
    pub(super) fn open(file: File, frames: u64) -> io::Result<Self> {
        let mut header = [0; HEADER_BYTES as usize];
        file.read_exact_at(&mut header, 0)?;
        let (levels, bytes) = layout(frames)?;
        if &header[..4] != MAGIC
            || header[4..] != frames.to_le_bytes()
            || file.metadata()?.len() != bytes
        {
            return Err(invalid_cache("invalid peak header or length"));
        }
        Ok(Self {
            storage: PeakStorage::Cache(file),
            levels,
        })
    }

    /// The recorder prepares base peaks while it drains its input. Build
    /// only the smaller mip levels when the completed WAV becomes a clip.
    pub(super) fn take(frames: u64, mut peaks: Vec<Peak>) -> io::Result<Self> {
        let (levels, bytes) = layout(frames)?;
        if peaks.len() as u64 != levels[0].count {
            return Err(invalid_cache("invalid recorded peak count"));
        }
        let count = usize::try_from((bytes - HEADER_BYTES) / PEAK_BYTES as u64)
            .map_err(|_| invalid_cache("recorded peak length exceeds address space"))?;
        peaks
            .try_reserve_exact(count - peaks.len())
            .map_err(io::Error::other)?;
        for previous in &levels[..levels.len() - 1] {
            let start = ((previous.offset - HEADER_BYTES) / PEAK_BYTES as u64) as usize;
            let end = start + previous.count as usize;
            for bucket in (start..end).step_by(MIP_RATIO) {
                let peak = peaks[bucket..(bucket + MIP_RATIO).min(end)]
                    .iter()
                    .copied()
                    .reduce(Peak::combine)
                    .expect("nonempty mip bucket");
                peaks.push(peak);
            }
        }
        Ok(Self {
            storage: PeakStorage::Take(peaks.into_boxed_slice()),
            levels,
        })
    }

    pub fn level_count(&self) -> usize {
        self.levels.len()
    }

    pub fn peak_count(&self, level: usize) -> Option<u64> {
        Some(self.levels.get(level)?.count)
    }

    /// Full-size source span of a bucket. The final bucket can be partial.
    pub fn frames_per_bucket(&self, level: usize) -> Option<u64> {
        self.levels.get(level)?;
        Some((BASE_FRAMES as u64).saturating_mul((MIP_RATIO as u64).saturating_pow(level as u32)))
    }

    /// Return the number of buckets available from `start` at `level`.
    pub fn read(&self, level: usize, start: u64, output: &mut [Peak]) -> io::Result<usize> {
        let level = *self
            .levels
            .get(level)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unknown peak level"))?;
        match &self.storage {
            PeakStorage::Cache(file) => read_level(file, level, start, output),
            PeakStorage::Take(peaks) => {
                let count = level.count.saturating_sub(start).min(output.len() as u64) as usize;
                if count != 0 {
                    let offset =
                        ((level.offset - HEADER_BYTES) / PEAK_BYTES as u64 + start) as usize;
                    output[..count].copy_from_slice(&peaks[offset..offset + count]);
                }
                Ok(count)
            }
        }
    }
}

fn read_level(file: &File, level: Level, start: u64, output: &mut [Peak]) -> io::Result<usize> {
    let count = level.count.saturating_sub(start).min(output.len() as u64) as usize;
    if count == 0 {
        return Ok(0);
    }
    let mut offset = level.offset + start * PEAK_BYTES as u64;
    let mut bytes = [0; 4096];
    for peaks in output[..count].chunks_mut(bytes.len() / PEAK_BYTES) {
        let encoded = &mut bytes[..peaks.len() * PEAK_BYTES];
        file.read_exact_at(encoded, offset)?;
        for (peak, data) in peaks.iter_mut().zip(encoded.chunks_exact(PEAK_BYTES)) {
            *peak = Peak::read(data)?;
        }
        offset += encoded.len() as u64;
    }
    Ok(count)
}

pub(super) fn build(pcm: &File, frames: u64, output: &File) -> io::Result<()> {
    let (levels, _) = layout(frames)?;
    let mut writer = BufWriter::new(output);
    writer.write_all(MAGIC)?;
    writer.write_all(&frames.to_le_bytes())?;

    let mut start = 0;
    let mut stereo = [StereoFrame::ZERO; BASE_FRAMES * 16];
    let mut bytes = vec![0; IO_BYTES];
    while start < frames {
        let count = read_pcm(pcm, frames, start, &mut stereo, &mut bytes)?;
        for bucket in stereo[..count].chunks(BASE_FRAMES) {
            let peak = bucket
                .iter()
                .copied()
                .map(Peak::from_frame)
                .reduce(Peak::combine);
            if let Some(peak) = peak {
                peak.write(&mut writer)?;
            }
        }
        start += count as u64;
    }

    for previous in &levels[..levels.len() - 1] {
        writer.flush()?;
        let mut index = 0;
        let mut buffer = [Peak::default(); 256];
        while index < previous.count {
            let count = read_level(output, *previous, index, &mut buffer)?;
            for bucket in buffer[..count].chunks(MIP_RATIO) {
                if let Some(peak) = bucket.iter().copied().reduce(Peak::combine) {
                    peak.write(&mut writer)?;
                }
            }
            index += count as u64;
        }
    }
    writer.flush()
}
