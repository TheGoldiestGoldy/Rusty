// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ExportFormat {
    Wav16,
    Wav24,
    WavFloat,
    Flac16,
    Flac24,
    Mp3Cbr,
    Mp3V0,
    Midi,
}

impl ExportFormat {
    pub(super) const ALL: [Self; 8] = [
        Self::Wav16,
        Self::Wav24,
        Self::WavFloat,
        Self::Flac16,
        Self::Flac24,
        Self::Mp3Cbr,
        Self::Mp3V0,
        Self::Midi,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Wav16 => "wav 16-bit",
            Self::Wav24 => "wav 24-bit",
            Self::WavFloat => "wav 32-bit float",
            Self::Flac16 => "flac 16-bit",
            Self::Flac24 => "flac 24-bit",
            Self::Mp3Cbr => "MP3 CBR",
            Self::Mp3V0 => "MP3 V0",
            Self::Midi => "MIDI",
        }
    }

    pub(super) fn extension(self) -> &'static str {
        match self {
            Self::Wav16 | Self::Wav24 | Self::WavFloat => "wav",
            Self::Flac16 | Self::Flac24 => "flac",
            Self::Mp3Cbr | Self::Mp3V0 => "mp3",
            Self::Midi => "mid",
        }
    }

    pub(super) fn bits(self) -> Option<u16> {
        match self {
            Self::Wav16 | Self::Flac16 => Some(16),
            Self::Wav24 | Self::Flac24 => Some(24),
            _ => None,
        }
    }
}

pub(super) fn export_error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

pub(super) fn export_wav_spec(rate: u32, bits: Option<u16>) -> hound::WavSpec {
    hound::WavSpec {
        channels: 2,
        sample_rate: rate,
        bits_per_sample: bits.unwrap_or(32),
        sample_format: if bits.is_some() {
            hound::SampleFormat::Int
        } else {
            hound::SampleFormat::Float
        },
    }
}

pub(super) fn export_cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("export cancelled".into())
    } else {
        Ok(())
    }
}

/// Room an export takes in the chosen folder while it runs.
pub(super) struct ExportSpace {
    /// Files still to be written.
    pub(super) files: u64,
    /// Renders still to be staged before the first of them is encoded.
    pub(super) staged: u64,
    pub(super) staged_frames: u64,
    /// The song without its ending, whose length is not known yet.
    pub(super) song_frames: u64,
    pub(super) rate: u32,
}

impl ExportSpace {
    /// The least it can take, so that an export that fits is never refused.
    pub(super) fn needed(&self, options: &ExportOptions) -> u64 {
        let rate = options.rate.unwrap_or(self.rate);
        let frames =
            (u128::from(self.song_frames) * u128::from(rate) / u128::from(self.rate)) as u64;
        let file = match options.format {
            ExportFormat::Wav16 => frames.saturating_mul(4),
            ExportFormat::Wav24 => frames.saturating_mul(6),
            ExportFormat::WavFloat => frames.saturating_mul(8),
            // How far these shrink the sound shows only afterwards.
            _ => 0,
        };
        let converted = if rate == self.rate {
            0
        } else {
            frames.saturating_mul(8)
        };
        let staged = self.staged_frames.saturating_mul(8);
        // Each staged render goes as soon as its file is written: the peak
        // comes at the first file or at the last.
        let first = staged.saturating_mul(self.staged).saturating_add(file);
        let last = staged.saturating_add(file.saturating_mul(self.files));
        first.max(last).saturating_add(converted)
    }
}

/// Refuse an export that cannot fit before it writes anything.
pub(super) fn check_export_space(folder: &Path, needed: u64) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else {
        return Ok(());
    };
    let mut disk = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` ends with a null byte and both pointers live through the call.
    if unsafe { libc::statvfs(path.as_ptr(), disk.as_mut_ptr()) } != 0 {
        return Ok(());
    }
    // SAFETY: statvfs returned 0, so it filled in the whole struct.
    let disk = unsafe { disk.assume_init() };
    let free = disk.f_bavail.saturating_mul(disk.f_frsize);
    // Some network folders report no size at all. The export then finds out itself.
    if disk.f_blocks == 0 || needed <= free {
        return Ok(());
    }
    let gigabytes = |bytes: u64| bytes as f64 / 1e9;
    Err(format!(
        "not enough space: this export needs {:.2} GB and the folder has {:.2} GB free. free some space or choose another folder.",
        gigabytes(needed),
        gigabytes(free)
    ))
}

pub(super) fn write_export_pcm(
    source: &Path,
    output: &Path,
    frames: u64,
    rate: u32,
    options: &ExportOptions,
    cancel: &AtomicBool,
) -> Result<ExportMeasurement, String> {
    let source_rate = hound::WavReader::open(source)
        .map_err(export_error)?
        .spec()
        .sample_rate;
    let converted = source.with_extension("converted.wav");
    let (source, frames) = if source_rate == rate {
        (source, frames)
    } else {
        let n = resample_export_wav(source, &converted, frames, source_rate, rate, cancel)?;
        (converted.as_path(), n)
    };
    let gain = match options.normalize {
        ExportNormalize::Off => 1.0,
        normalize => {
            normalize_export_pcm(source, frames, rate, normalize, options.target_lufs, cancel)?
        }
    };
    let mut chunks = export_wav_chunks(source, frames)?.map(|chunk| {
        export_cancelled(cancel)?;
        let mut chunk = chunk?;
        for sample in &mut chunk {
            *sample *= gain;
        }
        Ok(chunk)
    });
    let bits = options.format.bits();
    match options.format {
        ExportFormat::Wav16 | ExportFormat::Wav24 | ExportFormat::WavFloat => {
            write_export_wav(output, rate, bits, options.dither, &mut chunks)?
        }
        ExportFormat::Flac16 | ExportFormat::Flac24 => write_export_flac(
            output,
            frames,
            rate,
            bits.unwrap(),
            options.dither,
            &mut chunks,
        )?,
        ExportFormat::Mp3Cbr | ExportFormat::Mp3V0 => {
            write_export_mp3(
                output,
                rate,
                options.format,
                options.mp3_bitrate,
                &mut chunks,
            )?;
        }
        ExportFormat::Midi => return Err("midi does not use the audio encoder".into()),
    }
    let mut loudness = daw_engine::LoudnessMeter::new(rate);
    let mut peak = daw_engine::TruePeakMeter::new(rate);
    daw_engine::audio_file::decode_to_chunks(output, rate, |stereo| {
        export_cancelled(cancel).map_err(daw_engine::audio_file::AudioLoadError::Decode)?;
        let interleaved: Vec<_> = stereo
            .iter()
            .flat_map(|frame| [frame.left, frame.right])
            .collect();
        loudness.push(&interleaved);
        peak.push(stereo);
        Ok(())
    })
    .map_err(export_error)?;
    Ok(ExportMeasurement {
        peak: peak.peaks().0,
        lufs: loudness.integrated_lufs(),
        ending_cut: false,
    })
}

fn normalize_export_pcm(
    source: &Path,
    frames: u64,
    rate: u32,
    mode: ExportNormalize,
    target_lufs: f64,
    cancel: &AtomicBool,
) -> Result<f32, String> {
    let mut loudness = daw_engine::LoudnessMeter::new(rate);
    let mut peak = daw_engine::TruePeakMeter::new(rate);
    for chunk in export_wav_chunks(source, frames)? {
        export_cancelled(cancel)?;
        let chunk = chunk?;
        loudness.push(&chunk);
        let stereo: Vec<_> = chunk
            .chunks_exact(2)
            .map(|pair| daw_engine::StereoFrame {
                left: pair[0],
                right: pair[1],
            })
            .collect();
        peak.push(&stereo);
    }
    let peak = peak.peaks().0;
    let peak_gain = if peak > 0.0 {
        10.0_f32.powf(-0.1 / 20.0) / peak
    } else {
        1.0
    };
    Ok(match mode {
        ExportNormalize::Off => 1.0,
        ExportNormalize::Peak => peak_gain,
        ExportNormalize::Loudness => loudness.integrated_lufs().map_or(1.0, |lufs| {
            10.0_f32
                .powf(((target_lufs - lufs) / 20.0) as f32)
                .min(peak_gain)
        }),
    })
}

/// Reads `frames` frames. A stem whose own limit came sooner is silent from
/// there to the end that all stems share.
fn export_wav_chunks(
    path: &Path,
    frames: u64,
) -> Result<impl Iterator<Item = Result<Vec<f32>, String>>, String> {
    let wav: hound::WavReader<ExportReader<fs::File>> =
        hound::WavReader::open(path).map_err(export_error)?;
    let mut samples = wav.into_samples::<f32>();
    let mut left = frames;
    Ok(std::iter::from_fn(move || {
        if left == 0 {
            return None;
        }
        let count = left.min(4096);
        left -= count;
        Some(
            (0..count * 2)
                .map(|_| samples.next().unwrap_or(Ok(0.0)).map_err(export_error))
                .collect(),
        )
    }))
}

fn resample_export_wav(
    source: &Path,
    output: &Path,
    frames: u64,
    from: u32,
    to: u32,
    cancel: &AtomicBool,
) -> Result<u64, String> {
    use rubato::Resampler;
    let mut resampler = rubato::FftFixedInOut::<f32>::new(from as usize, to as usize, 4096, 2)
        .map_err(export_error)?;
    let mut reader = hound::WavReader::open(source)
        .map_err(export_error)?
        .into_samples::<f32>();
    let mut writer =
        hound::WavWriter::create(output, export_wav_spec(to, None)).map_err(export_error)?;
    let mut input = resampler.input_buffer_allocate(true);
    let mut converted = resampler.output_buffer_allocate(true);
    let expected = frames
        .saturating_mul(u64::from(to))
        .div_ceil(u64::from(from));
    if expected > MAX_WAV_FRAMES {
        return Err("resampled pcm exceeds the wav staging limit".into());
    }
    let mut skip = resampler.output_delay();
    let mut read = 0;
    let mut written = 0;
    while written < expected {
        export_cancelled(cancel)?;
        for index in 0..resampler.input_frames_next() {
            for channel in &mut input {
                channel[index] = if read < frames * 2 {
                    read += 1;
                    reader.next().unwrap_or(Ok(0.0)).map_err(export_error)?
                } else {
                    0.0
                };
            }
        }
        let (_, count) = resampler
            .process_into_buffer(&input, &mut converted, None)
            .map_err(export_error)?;
        let first = skip.min(count);
        skip -= first;
        let take = (expected - written).min((count - first) as u64) as usize;
        for (&left, &right) in converted[0][first..first + take]
            .iter()
            .zip(&converted[1][first..first + take])
        {
            writer.write_sample(left).map_err(export_error)?;
            writer.write_sample(right).map_err(export_error)?;
            written += 1;
        }
    }
    writer.finalize().map_err(export_error)?;
    Ok(written)
}

fn export_quantizer(
    bits: u16,
    mode: daw_engine::dither::DitherMode,
) -> impl FnMut(usize, f32) -> i32 {
    let mut channels = [
        daw_engine::Dither::new(u32::from(bits), mode),
        daw_engine::Dither::new(u32::from(bits), mode),
    ];
    // Give each channel a distinct phase in the deterministic noise stream.
    for _ in 0..37 {
        channels[1].quantize(0.0);
    }
    move |index, sample| {
        let sample = channels[index % 2].quantize(sample.clamp(-1.0, 1.0));
        if bits == 16 {
            i32::from(daw_engine::dither::to_i16(sample))
        } else {
            daw_engine::dither::to_i24(sample)
        }
    }
}

pub(super) fn write_export_wav(
    output: &Path,
    rate: u32,
    bits: Option<u16>,
    dither: daw_engine::dither::DitherMode,
    chunks: impl Iterator<Item = Result<Vec<f32>, String>>,
) -> Result<(), String> {
    let mut writer =
        hound::WavWriter::create(output, export_wav_spec(rate, bits)).map_err(export_error)?;
    let mut convert = export_quantizer(bits.unwrap_or(24), dither);
    for chunk in chunks {
        for (index, sample) in chunk?.into_iter().enumerate() {
            if bits.is_some() {
                writer
                    .write_sample(convert(index, sample))
                    .map_err(export_error)?;
            } else {
                writer.write_sample(sample).map_err(export_error)?;
            }
        }
    }
    writer.finalize().map_err(export_error)
}

fn write_export_flac(
    output: &Path,
    frames: u64,
    rate: u32,
    bits: u16,
    dither: daw_engine::dither::DitherMode,
    chunks: impl Iterator<Item = Result<Vec<f32>, String>>,
) -> Result<(), String> {
    use flacenc::{
        bitsink::ByteSink,
        component::{BitRepr, StreamInfo},
        error::Verify,
        source::{Fill, FrameBuf},
    };
    const BLOCK: usize = 4096;
    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|(_, error)| export_error(error))?;
    let mut info = StreamInfo::new(rate as usize, 2, usize::from(bits)).map_err(export_error)?;
    info.set_block_sizes(BLOCK, BLOCK).map_err(export_error)?;
    info.set_total_samples(frames as usize);
    let mut writer = ExportWriter::new(fs::File::create(output).map_err(export_error)?);
    writer
        .write_all(b"fLaC\x80\x00\x00\x22")
        .map_err(export_error)?;
    let mut sink = ByteSink::new();
    info.write(&mut sink).map_err(export_error)?;
    writer.write_all(sink.as_slice()).map_err(export_error)?;
    let mut buffer = FrameBuf::with_size(2, BLOCK).map_err(export_error)?;
    let mut convert = export_quantizer(bits, dither);
    for (number, chunk) in chunks.enumerate() {
        let pcm: Vec<_> = chunk?
            .into_iter()
            .enumerate()
            .map(|(i, sample)| convert(i, sample))
            .collect();
        buffer.fill_interleaved(&pcm).map_err(export_error)?;
        let frame = flacenc::encode_fixed_size_frame(&config, &buffer, number, &info)
            .map_err(export_error)?;
        sink.clear();
        frame.write(&mut sink).map_err(export_error)?;
        writer.write_all(sink.as_slice()).map_err(export_error)?;
    }
    writer.flush().map_err(export_error)
}

#[cfg(test)]
mod export_format_tests {
    use super::*;

    #[test]
    fn stems_staged_together_count_together() {
        let space = |files, staged| ExportSpace {
            files,
            staged,
            staged_frames: 1_500,
            song_frames: 1_000,
            rate: 48_000,
        };
        let needed = |space: ExportSpace, format, rate| {
            space.needed(&ExportOptions {
                format,
                rate,
                ..ExportOptions::default()
            })
        };
        // Ten renders of 12,000 bytes and the first file of 8,000.
        assert_eq!(needed(space(10, 10), ExportFormat::WavFloat, None), 128_000);
        // One render at a time: the last one beside all ten files.
        assert_eq!(needed(space(10, 1), ExportFormat::WavFloat, None), 92_000);
        assert_eq!(needed(space(1, 1), ExportFormat::Wav16, None), 16_000);
        assert_eq!(needed(space(10, 10), ExportFormat::Mp3V0, None), 120_000);
        // 2,000 frames at 96 kHz: ten files of 16,000 and one conversion.
        assert_eq!(
            needed(space(10, 10), ExportFormat::WavFloat, Some(96_000)),
            188_000
        );

        let folder = std::env::temp_dir();
        assert_eq!(check_export_space(&folder, 0), Ok(()));
        let error = check_export_space(&folder, u64::MAX).unwrap_err();
        assert!(error.starts_with("not enough space"), "{error}");
        assert_eq!(check_export_space(Path::new("/no/such/folder"), 1), Ok(()));
    }

    #[test]
    fn lame_cbr_and_v0_decode_and_loudness_normalization_hits_target() {
        let directory = std::env::temp_dir().join(format!("rusty-mp3-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.wav");
        let rate = 48_000;
        let signal: Vec<f32> = (0..rate)
            .map(|n| {
                let time = n as f32 / rate as f32;
                0.12 * (std::f32::consts::TAU * 337.0 * time).sin()
                    + 0.03 * (std::f32::consts::TAU * (113.0 * time + 109.0 * time * time)).sin()
            })
            .collect();
        write_export_wav(
            &source,
            rate,
            None,
            DitherMode::Truncation,
            signal
                .chunks(4096)
                .map(|chunk| Ok(chunk.iter().flat_map(|x| [*x, *x]).collect())),
        )
        .unwrap();
        for (index, format) in [ExportFormat::Mp3Cbr, ExportFormat::Mp3V0]
            .into_iter()
            .enumerate()
        {
            let output = directory.join(format!("encoded-{index}.mp3"));
            let options = ExportOptions {
                format,
                normalize: ExportNormalize::Loudness,
                ..ExportOptions::default()
            };
            let measure = write_export_pcm(
                &source,
                &output,
                signal.len() as u64,
                rate,
                &options,
                &AtomicBool::new(false),
            )
            .unwrap();
            assert!((measure.lufs.unwrap() + 14.0).abs() <= 0.2);
            let mut loader = MediaLoader::new(directory.join("cache"), false);
            let audio = Studio::prepare_audio_file(&mut loader, &output, rate)
                .unwrap()
                .resident_frames()
                .unwrap();
            // The import decoder exposes encoder delay. Align the PCM before
            // comparing the decoded signal and measuring its loudness.
            let reference = &signal[2400..12_000];
            let correlation = |lag| {
                let mut dot = 0.0_f64;
                let mut reference_energy = 0.0_f64;
                let mut decoded_energy = 0.0_f64;
                for (&a, b) in reference
                    .iter()
                    .step_by(8)
                    .zip(audio[2400 + lag..].iter().step_by(8))
                {
                    let (a, b) = (f64::from(a), f64::from(b.left));
                    dot += a * b;
                    reference_energy += a * a;
                    decoded_energy += b * b;
                }
                dot / (reference_energy * decoded_energy).sqrt()
            };
            let (lag, correlation) = (0..2400)
                .map(|lag| (lag, correlation(lag)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap();
            assert!(correlation > 0.99, "{correlation}");
            let decoded: Vec<_> = audio[lag..lag + signal.len()]
                .iter()
                .flat_map(|frame| [frame.left, frame.right])
                .collect();
            let mut loudness = daw_engine::LoudnessMeter::new(rate);
            loudness.push(&decoded);
            assert!((loudness.integrated_lufs().unwrap() + 14.0).abs() < 0.2);
        }
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn wav_and_flac_preserve_integer_pcm_at_both_depths() {
        let directory = std::env::temp_dir().join(format!("rusty-lossless-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        // Include a short final FLAC frame and distinct signals in both channels.
        let samples: Vec<_> = (0..4096 + 37)
            .flat_map(|i| [((i % 233) - 116) as f32 / 128.0, 0.125])
            .collect();
        let chunks = || samples.chunks(8192).map(|samples| Ok(samples.to_vec()));
        for bits in [16, 24] {
            let wav = directory.join("sound.wav");
            let flac = directory.join("sound.flac");
            write_export_wav(&wav, 48_000, Some(bits), DitherMode::Truncation, chunks()).unwrap();
            write_export_flac(
                &flac,
                samples.len() as u64 / 2,
                48_000,
                bits,
                DitherMode::Truncation,
                chunks(),
            )
            .unwrap();
            let mut loader = MediaLoader::new(directory.join("cache"), false);
            let wav = Studio::prepare_audio_file(&mut loader, &wav, 48_000)
                .unwrap()
                .resident_frames()
                .unwrap();
            let flac = Studio::prepare_audio_file(&mut loader, &flac, 48_000)
                .unwrap()
                .resident_frames()
                .unwrap();
            assert_eq!(flac.len() * 2, samples.len());
            assert!(
                wav.iter()
                    .zip(flac.iter())
                    .all(|(a, b)| a.left == b.left && a.right == b.right)
            );
        }
        fs::remove_dir_all(directory).unwrap();
    }
}
