// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs::{File, Metadata};
use std::io::{self, Seek};
use std::num::NonZeroU32;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use daw_core::preview::Sha256;

use crate::graph::StereoFrame;

use super::AssetId;
use super::cache::invalid_cache;
use super::pcm::{BLOCK_FRAMES, CheckedPcm};
use super::peaks::{BASE_FRAMES, Peak, PeakFile};

/// Build the read integrity index and waveform on the WAV writer thread.
/// Only one hash state and peak bucket hold in-progress sample data.
pub struct RecordingIndex {
    rate: NonZeroU32,
    channels: u16,
    frames: u64,
    checksum: Sha256,
    checksums: Vec<[u8; 32]>,
    peak: Option<Peak>,
    peaks: Vec<Peak>,
}

impl RecordingIndex {
    pub fn new(rate: u32, channels: u16) -> io::Result<Self> {
        let rate = NonZeroU32::new(rate)
            .filter(|_| matches!(channels, 1 | 2))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "invalid recording format")
            })?;
        Ok(Self {
            rate,
            channels,
            frames: 0,
            checksum: Sha256::new(),
            checksums: Vec::new(),
            peak: None,
            peaks: Vec::new(),
        })
    }

    /// Index the exact frame just written, after any padding or channel selection.
    pub fn push(&mut self, mut frame: StereoFrame) {
        self.checksum.update(&frame.left.to_le_bytes());
        if self.channels == 2 {
            self.checksum.update(&frame.right.to_le_bytes());
        } else {
            frame.right = frame.left;
        }
        let peak = Peak::from_frame(frame);
        self.peak = Some(self.peak.map_or(peak, |previous| previous.combine(peak)));
        self.frames += 1;
        if self.frames.is_multiple_of(BLOCK_FRAMES) {
            self.checksums
                .push(std::mem::take(&mut self.checksum).finish());
        }
        if self.frames.is_multiple_of(BASE_FRAMES as u64) {
            self.peaks.extend(self.peak.take());
        }
    }

    /// Hold the writer's own file descriptor across the rename. Use only
    /// after Hound has finalized and flushed the WAV header.
    pub fn finish(mut self, file: File) -> io::Result<FinalizedRecording> {
        if !self.frames.is_multiple_of(BLOCK_FRAMES) {
            self.checksums.push(self.checksum.finish());
        }
        self.peaks.extend(self.peak);
        Ok(FinalizedRecording {
            written: file.metadata()?,
            file,
            rate: self.rate,
            channels: self.channels,
            frames: self.frames,
            checksums: self.checksums.into_boxed_slice(),
            peaks: self.peaks,
        })
    }
}

pub struct FinalizedRecording {
    written: Metadata,
    file: File,
    rate: NonZeroU32,
    channels: u16,
    frames: u64,
    checksums: Box<[[u8; 32]]>,
    peaks: Vec<Peak>,
}

impl FinalizedRecording {
    pub fn frames(&self) -> u64 {
        self.frames
    }

    pub(super) fn rate(&self) -> u32 {
        self.rate.get()
    }

    /// The original directory entry can move but cannot be mistaken for a
    /// different file with the same duration, including after publication.
    pub fn verify_path(&self, path: &Path) -> io::Result<()> {
        let named = std::fs::symlink_metadata(path)?;
        let open = self.file.metadata()?;
        let payload = |metadata: &Metadata| {
            (
                metadata.dev(),
                metadata.ino(),
                metadata.len(),
                metadata.mtime(),
                metadata.mtime_nsec(),
            )
        };
        if !named.is_file()
            || payload(&named) != payload(&open)
            || payload(&open) != payload(&self.written)
        {
            return Err(invalid_cache("recording file changed before publication"));
        }
        Ok(())
    }

    pub(super) fn readers(mut self, path: &Path) -> io::Result<(AssetId, CheckedPcm, PeakFile)> {
        self.verify_path(path)?;
        self.file.rewind()?;
        let wave = hound::WavReader::new(&mut self.file).map_err(io::Error::other)?;
        let spec = wave.spec();
        if u64::from(wave.duration()) != self.frames
            || spec.channels != self.channels
            || spec.sample_rate != self.rate.get()
            || spec.bits_per_sample != 32
            || spec.sample_format != hound::SampleFormat::Float
        {
            return Err(invalid_cache(
                "finalized WAV format differs from the recorder",
            ));
        }
        let offset = wave.into_inner().stream_position()?;
        self.verify_path(path)?;

        // A live take's identity binds its exact ordered PCM blocks and
        // format. It is never registered in the canonical whole-file cache.
        let mut digest = Sha256::new();
        digest.update(b"Rusty live take PCM v1\0");
        digest.update(&self.rate.get().to_le_bytes());
        digest.update(&self.channels.to_le_bytes());
        digest.update(&self.frames.to_le_bytes());
        for checksum in &self.checksums {
            digest.update(checksum);
        }
        let id = AssetId {
            content_digest: digest.finish(),
            sample_rate: self.rate,
        };
        let peaks = PeakFile::take(self.frames, self.peaks)?;
        let pcm = CheckedPcm::take(
            self.file,
            offset,
            self.frames,
            self.channels,
            self.checksums,
        )?;
        pcm.verify_version()?;
        Ok((id, pcm, peaks))
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, OpenOptions};
    use std::io::{SeekFrom, Write};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::media::{AudioAsset, MediaLoader};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let root = std::env::temp_dir().join(format!(
                "rusty-indexed-take-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            Self(root)
        }

        fn write(&self, path: &Path, wrong_block: bool) -> FinalizedRecording {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(path)
                .unwrap();
            let mut wav = hound::WavWriter::new(
                file.try_clone().unwrap(),
                hound::WavSpec {
                    channels: 1,
                    sample_rate: 1000,
                    bits_per_sample: 32,
                    sample_format: hound::SampleFormat::Float,
                },
            )
            .unwrap();
            let mut index = RecordingIndex::new(1000, 1).unwrap();
            for frame in 0..10_010 {
                let sample = if frame < 9000 { 0.125_f32 } else { -0.375_f32 };
                wav.write_sample(if wrong_block && frame == 9000 {
                    0.5
                } else {
                    sample
                })
                .unwrap();
                index.push(StereoFrame {
                    left: sample,
                    right: 0.875,
                });
            }
            wav.finalize().unwrap();
            index.finish(file).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn indexed_float_mono_take_reuses_wav_and_checks_late_blocks() {
        let fixture = Fixture::new();
        let partial = fixture.0.join("take.wav.partial");
        let path = fixture.0.join("take.wav");
        let take = fixture.write(&partial, false);
        fs::rename(&partial, &path).unwrap();
        let cache = fixture.0.join("cache");
        let mut loader = MediaLoader::new(cache.clone(), true).with_resident_threshold(0);
        let asset = loader.load_recording(&path, 1000, take).unwrap();
        let AudioAsset::Streamed(take) = asset.as_ref() else {
            panic!("expected direct take")
        };
        assert_eq!(loader.decoder_calls(), 0);
        assert!(!cache.exists());
        let mut reader = take.blocking_reader().unwrap();
        let mut frame = [StereoFrame::ZERO];
        assert_eq!(reader.read_at(9000, &mut frame).unwrap(), 1);
        assert_eq!(
            frame[0],
            StereoFrame {
                left: -0.375,
                right: -0.375
            }
        );
        let mut peak = [Peak::default(); 1];
        take.peaks()
            .read(take.peaks().level_count() - 1, 0, &mut peak)
            .unwrap();
        assert_eq!(
            peak[0],
            Peak {
                left_min: -0.375,
                left_max: 0.125,
                right_min: -0.375,
                right_max: 0.125
            }
        );

        // A cached scratch block is invalidated by an in-place source edit.
        let mut patch = OpenOptions::new().write(true).open(&path).unwrap();
        patch.seek(SeekFrom::End(-4)).unwrap();
        patch.write_all(&0.625_f32.to_le_bytes()).unwrap();
        assert!(reader.read_at(9000, &mut frame).is_err());

        let resident_path = fixture.0.join("resident.wav");
        let resident_take = fixture.write(&resident_path, false);
        let mut disabled = MediaLoader::new(cache, false);
        let loaded = disabled
            .load_recording(&resident_path, 1000, resident_take)
            .unwrap();
        let AudioAsset::Resident(resident) = loaded.as_ref() else {
            panic!("expected resident fallback")
        };
        assert_eq!(
            resident.frames[9000],
            StereoFrame {
                left: -0.375,
                right: -0.375
            }
        );
    }

    #[test]
    fn direct_take_cannot_use_another_file_or_pass_a_mismatched_block() {
        let fixture = Fixture::new();
        let path = fixture.0.join("ready.wav");
        let other_path = fixture.0.join("other.wav");
        let take = fixture.write(&path, true);
        let _other = fixture.write(&other_path, false);
        assert!(take.verify_path(&other_path).is_err());
        let mut loader = MediaLoader::new(fixture.0.join("cache"), true).with_resident_threshold(0);
        let asset = loader.load_recording(&path, 1000, take).unwrap();
        let AudioAsset::Streamed(asset) = asset.as_ref() else {
            panic!("expected direct take")
        };
        let mut frame = [StereoFrame::ZERO];
        let error = asset
            .blocking_reader()
            .unwrap()
            .read_at(9000, &mut frame)
            .unwrap_err();
        assert!(error.to_string().contains("block checksum differs"));
    }
}
