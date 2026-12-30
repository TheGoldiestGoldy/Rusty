// SPDX-License-Identifier: GPL-3.0-or-later
//! Audio asset decoding and optional offline sample-rate conversion.
//! This module MUST be called on a worker/control thread BEFORE starting an audio stream.
//! Symphonia decodes supported formats into immutable in-memory stereo frames.

use std::{fmt, fs::File, path::Path};

use symphonia::{
    core::{
        audio::SampleBuffer,
        codecs::DecoderOptions,
        errors::Error as SymphoniaError,
        formats::FormatOptions,
        io::{MediaSource, MediaSourceStream},
        meta::MetadataOptions,
        probe::Hint,
    },
    default::{get_codecs, get_probe},
};

use crate::graph::{Source, StereoFrame};

/// Maximum decoded frames per audio clip (30 minutes at 96 kHz).
/// Longer material needs a disk-streaming engine, not RAM buffering.
pub(crate) const MAX_FRAMES: usize = 30 * 60 * 96_000;

#[derive(Debug)]
pub enum AudioLoadError {
    Io(std::io::Error),
    Decode(String),
    InvalidSampleRate,
    TooLong,
    Empty,
}

impl fmt::Display for AudioLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "audio input: {error}"),
            Self::Decode(error) => write!(f, "audio decoder: {error}"),
            Self::InvalidSampleRate => write!(f, "invalid file or project sample rate"),
            Self::TooLong => write!(f, "audio clip exceeds safe in-memory frame limit"),
            Self::Empty => write!(f, "audio file contains no decodable audio frames"),
        }
    }
}
impl std::error::Error for AudioLoadError {}
impl From<std::io::Error> for AudioLoadError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

/// Run a decoder over a file from anywhere. Symphonia can panic on a damaged
/// header (a sample rate of zero, for one); that is this file's error, not the
/// end of Rusty.
pub(crate) fn contained<T>(read: impl FnOnce() -> T) -> Result<T, &'static str> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(read))
        .map_err(|_| "the file is too damaged to read")
}

/// A sample read from a file, made safe for the mix: not-a-number and
/// infinity become silence, and a value too large to sum is limited. A float
/// file can hold any bit pattern, and one NaN stays in a filter for ever.
pub fn usable_sample(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-1.0e6, 1.0e6)
    } else {
        0.0
    }
}

/// Load and decode WAV/FLAC/MP3/OGG and other enabled Symphonia formats.
/// Stereo channels use the first two channels; mono is copied to L/R.
/// Multichannel downmix is NOT implemented. Linear offline SRC is a temporary
/// quality compromise, and must be replaced before professional exports.
pub fn decode_to_source(
    path: &Path,
    project_sample_rate: u32,
    start_frame: u64,
) -> Result<Source, AudioLoadError> {
    contained(|| decode_resident(path, project_sample_rate, start_frame))
        .unwrap_or_else(|error| Err(AudioLoadError::Decode(error.into())))
}

/// Decode audio that is compiled into the program.
pub(crate) fn decode_embedded(
    bytes: &'static [u8],
    extension: &str,
    project_sample_rate: u32,
) -> Result<Source, AudioLoadError> {
    let bytes = Box::new(std::io::Cursor::new(bytes));
    decode_media(bytes, Some(extension), project_sample_rate, 0)
}

fn decode_resident(
    path: &Path,
    project_sample_rate: u32,
    start_frame: u64,
) -> Result<Source, AudioLoadError> {
    if project_sample_rate == 0 {
        return Err(AudioLoadError::InvalidSampleRate);
    }
    let extension = path.extension().and_then(|ext| ext.to_str());
    let file = Box::new(File::open(path)?);
    decode_media(file, extension, project_sample_rate, start_frame)
}

fn decode_media(
    media: Box<dyn MediaSource>,
    extension: Option<&str>,
    project_sample_rate: u32,
    start_frame: u64,
) -> Result<Source, AudioLoadError> {
    if project_sample_rate == 0 {
        return Err(AudioLoadError::InvalidSampleRate);
    }
    let mss = MediaSourceStream::new(media, Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = extension {
        hint.with_extension(extension);
    }
    let mut format = get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| AudioLoadError::Decode(e.to_string()))?
        .format;
    let track = format.default_track().ok_or(AudioLoadError::Empty)?;
    let track_id = track.id;
    let input_sample_rate = track
        .codec_params
        .sample_rate
        .ok_or(AudioLoadError::InvalidSampleRate)?;
    let mut decoder = get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| AudioLoadError::Decode(e.to_string()))?;
    let mut frames = Vec::<StereoFrame>::new();

    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(error) => return Err(AudioLoadError::Decode(error.to_string())),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::ResetRequired) => {
                return Err(AudioLoadError::Decode(
                    "stream changed codec parameters".into(),
                ));
            }
            Err(error) => return Err(AudioLoadError::Decode(error.to_string())),
        };
        let count = decoded.spec().channels.count();
        if count == 0 {
            return Err(AudioLoadError::Decode("audio has zero channels".into()));
        }
        let mut float_samples =
            SampleBuffer::<f32>::new(decoded.capacity() as u64, *decoded.spec());
        float_samples.copy_interleaved_ref(decoded);
        let chunk_count = float_samples.samples().len() / count;
        if frames.len().saturating_add(chunk_count) > MAX_FRAMES {
            return Err(AudioLoadError::TooLong);
        }
        for channels in float_samples.samples().chunks_exact(count) {
            frames.push(StereoFrame {
                left: usable_sample(channels[0]),
                right: usable_sample(channels.get(1).copied().unwrap_or(channels[0])),
            });
        }
    }

    if frames.is_empty() {
        return Err(AudioLoadError::Empty);
    }
    let frames = if input_sample_rate == project_sample_rate {
        frames
    } else {
        // The sample rate comes from the file. An absurd one would ask the
        // resampler for gigabytes.
        check_chunked_resampler_workspace(input_sample_rate, project_sample_rate)?;
        resample_band_limited(&frames, input_sample_rate, project_sample_rate)?
    };
    Ok(Source::Samples {
        frames: crate::process::shared(|| frames.into()),
        start_frame,
    })
}

/// Decode on a control thread, delivering bounded chunks at the project rate.
///
/// The consumer may perform blocking I/O; neither this function nor its
/// callback is suitable for the audio thread. Chunks already delivered are not
/// rolled back if decoding or the callback subsequently fails.
pub fn decode_to_chunks(
    path: &Path,
    project_sample_rate: u32,
    consume: impl FnMut(&[StereoFrame]) -> Result<(), AudioLoadError>,
) -> Result<u64, AudioLoadError> {
    if project_sample_rate == 0 {
        return Err(AudioLoadError::InvalidSampleRate);
    }
    decode_open_file_to_chunks(File::open(path)?, path, project_sample_rate, consume)
}

pub fn decode_open_file_to_chunks(
    file: File,
    path: &Path,
    project_sample_rate: u32,
    mut consume: impl FnMut(&[StereoFrame]) -> Result<(), AudioLoadError>,
) -> Result<u64, AudioLoadError> {
    contained(|| {
        decode_chunks(file, path, Some(project_sample_rate), |_, samples| {
            consume(samples)
        })
    })
    .unwrap_or_else(|error| Err(AudioLoadError::Decode(error.into())))
}

/// Decode for offline measurement without moving a file's sample peaks
/// through the project resampler. The decoder owns the file throughout.
pub fn decode_native_chunks(
    path: &Path,
    consume: impl FnMut(u32, &[StereoFrame]) -> Result<(), AudioLoadError>,
) -> Result<u64, AudioLoadError> {
    let file = File::open(path)?;
    contained(|| decode_chunks(file, path, None, consume))
        .unwrap_or_else(|error| Err(AudioLoadError::Decode(error.into())))
}

fn decode_chunks(
    file: File,
    path: &Path,
    target_rate: Option<u32>,
    mut deliver: impl FnMut(u32, &[StereoFrame]) -> Result<(), AudioLoadError>,
) -> Result<u64, AudioLoadError> {
    use rubato::Resampler;
    use std::os::unix::fs::FileExt;

    if target_rate == Some(0) {
        return Err(AudioLoadError::InvalidSampleRate);
    }
    let mut magic = [0_u8; 4];
    let aiff = file.read_exact_at(&mut magic, 0).is_ok() && &magic == b"FORM";
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|ext| ext.to_str()) {
        hint.with_extension(extension);
    }
    let mut format = get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|error| AudioLoadError::Decode(error.to_string()))?
        .format;
    let track = format.default_track().ok_or(AudioLoadError::Empty)?;
    let track_id = track.id;
    let input_rate = track
        .codec_params
        .sample_rate
        .ok_or(AudioLoadError::InvalidSampleRate)?;
    if input_rate == 0 {
        return Err(AudioLoadError::InvalidSampleRate);
    }
    let project_sample_rate = target_rate.unwrap_or(input_rate);
    let mut consume = |samples: &[StereoFrame]| deliver(project_sample_rate, samples);
    let mut params = std::borrow::Cow::Borrowed(&track.codec_params);
    let flac = params.codec == symphonia::core::codecs::CODEC_TYPE_FLAC;
    if flac {
        // Let the FLAC decoder supply only STREAMINFO's optional sample
        // count, even if its enclosing container provides a duration estimate.
        params.to_mut().n_frames = None;
    }
    let mut decoder = get_codecs()
        .make(&params, &DecoderOptions::default())
        .map_err(|error| AudioLoadError::Decode(error.to_string()))?;
    // Symphonia's RIFF/AIFF and uncompressed CAF readers derive n_frames
    // from complete fixed-size blocks. Other demuxers may use container ticks.
    let expected_input = if flac || params.frames_per_block.is_some() {
        decoder.codec_params().n_frames
    } else {
        None
    };
    let mut resampler = if input_rate == project_sample_rate {
        None
    } else {
        check_chunked_resampler_workspace(input_rate, project_sample_rate)?;
        Some(
            rubato::FftFixedInOut::<f32>::new(
                input_rate as usize,
                project_sample_rate as usize,
                4096,
                2,
            )
            .map_err(|_| AudioLoadError::InvalidSampleRate)?,
        )
    };
    let chunk_in = resampler.as_ref().map_or(0, |r| r.input_frames_next());
    let chunk_out = resampler.as_ref().map_or(0, |r| r.output_frames_next());
    let mut wave_in = vec![vec![0.0_f32; chunk_in]; 2];
    let mut wave_out = vec![vec![0.0_f32; chunk_out]; 2];
    let mut pending = 0usize;
    let mut input_frames = 0u64;
    let mut emitted = 0u64;
    let mut discard = resampler.as_ref().map_or(0, |r| r.output_delay());
    let mut output = Vec::with_capacity(chunk_out.max(4096));

    // Full resampler chunks always have enough preceding input to emit every
    // output sample after the filter delay. The final zero-padded chunks are
    // capped at the exact ceil(input * output_rate / input_rate) length.
    let process = |resampler: &mut rubato::FftFixedInOut<f32>,
                   wave_in: &mut Vec<Vec<f32>>,
                   wave_out: &mut Vec<Vec<f32>>,
                   limit: u64,
                   discard: &mut usize,
                   emitted: &mut u64,
                   output: &mut Vec<StereoFrame>,
                   consume: &mut dyn FnMut(&[StereoFrame]) -> Result<(), AudioLoadError>|
     -> Result<(), AudioLoadError> {
        resampler
            .process_into_buffer(wave_in, wave_out, None)
            .map_err(|error| AudioLoadError::Decode(format!("resample: {error}")))?;
        output.clear();
        for (&left, &right) in wave_out[0].iter().zip(&wave_out[1]) {
            if *discard > 0 {
                *discard -= 1;
            } else if *emitted < limit {
                output.push(StereoFrame { left, right });
                *emitted += 1;
            }
        }
        if !output.is_empty() {
            consume(output)?;
        }
        Ok(())
    };

    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(error) => return Err(AudioLoadError::Decode(error.to_string())),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(SymphoniaError::DecodeError(_)) if target_rate.is_some() => continue,
            Err(SymphoniaError::ResetRequired) => {
                return Err(AudioLoadError::Decode(
                    "stream changed codec parameters".into(),
                ));
            }
            Err(error) => return Err(AudioLoadError::Decode(error.to_string())),
        };
        let channels = decoded.spec().channels.count();
        if target_rate.is_none() && (channels > 2 || decoded.spec().rate != input_rate) {
            return Err(AudioLoadError::Decode(
                "measurement needs a fixed-rate mono or stereo file".into(),
            ));
        }
        if channels == 0 {
            return Err(AudioLoadError::Decode("audio has zero channels".into()));
        }
        let mut samples = SampleBuffer::<f32>::new(decoded.capacity() as u64, *decoded.spec());
        samples.copy_interleaved_ref(decoded);
        let count = samples.samples().len() / channels;
        input_frames = input_frames
            .checked_add(u64::try_from(count).map_err(|_| AudioLoadError::TooLong)?)
            .ok_or(AudioLoadError::TooLong)?;
        if let Some(resampler) = resampler.as_mut() {
            for channel in samples.samples().chunks_exact(channels) {
                wave_in[0][pending] = usable_sample(channel[0]);
                wave_in[1][pending] = usable_sample(channel.get(1).copied().unwrap_or(channel[0]));
                pending += 1;
                if pending == chunk_in {
                    process(
                        resampler,
                        &mut wave_in,
                        &mut wave_out,
                        u64::MAX,
                        &mut discard,
                        &mut emitted,
                        &mut output,
                        &mut consume,
                    )?;
                    pending = 0;
                }
            }
        } else {
            let mut frames = Vec::with_capacity(count);
            for channel in samples.samples().chunks_exact(channels) {
                frames.push(StereoFrame {
                    left: usable_sample(channel[0]),
                    right: usable_sample(channel.get(1).copied().unwrap_or(channel[0])),
                });
            }
            // Same-rate packets are bounded by the decoder packet size.
            consume(&frames)?;
        }
    }
    // Symphonia counts the 8-byte header of an AIFF sound chunk as audio, so
    // a whole file holds that many frames less than it reports.
    let surplus = if aiff {
        aiff_surplus_frames(decoder.codec_params())
    } else {
        0
    };
    if let Some(expected) = expected_input
        && !(expected.saturating_sub(surplus)..=expected).contains(&input_frames)
    {
        return Err(AudioLoadError::Decode(format!(
            "source declared {expected} frames but decoded {input_frames}"
        )));
    }
    if input_frames == 0 {
        return Err(AudioLoadError::Empty);
    }
    let output_frames = chunked_output_frames(input_frames, input_rate, project_sample_rate)?;
    if let Some(resampler) = resampler.as_mut() {
        while emitted < output_frames {
            for channel in &mut wave_in {
                channel[pending..].fill(0.0);
            }
            process(
                resampler,
                &mut wave_in,
                &mut wave_out,
                output_frames,
                &mut discard,
                &mut emitted,
                &mut output,
                &mut consume,
            )?;
            pending = 0;
        }
    }
    Ok(output_frames)
}

fn aiff_surplus_frames(params: &symphonia::core::codecs::CodecParameters) -> u64 {
    use symphonia::core::codecs::{CODEC_TYPE_PCM_F32BE, CODEC_TYPE_PCM_F64BE};
    let width = match (params.bits_per_sample, params.codec) {
        (Some(bits), _) => u64::from(bits.div_ceil(8)),
        (None, CODEC_TYPE_PCM_F32BE) => 4,
        (None, CODEC_TYPE_PCM_F64BE) => 8,
        // A-law and mu-law.
        (None, _) => 1,
    };
    let channels = params
        .channels
        .map_or(1, |channels| channels.count() as u64);
    8 / (width * channels).max(1)
}

// Rubato rounds its chunk up to complete input/output rate-ratio units. A
// small input packet can therefore request a huge FFT for a malformed rate.
pub fn check_chunked_resampler_workspace(
    input_rate: u32,
    output_rate: u32,
) -> Result<(), AudioLoadError> {
    const MAX_FFT_FRAMES: u64 = 262_144;
    let (mut divisor, mut remainder) = (u64::from(input_rate), u64::from(output_rate));
    while remainder != 0 {
        (divisor, remainder) = (remainder, divisor % remainder);
    }
    let input_unit = u64::from(input_rate) / divisor;
    let output_unit = u64::from(output_rate) / divisor;
    let chunks = 4096_u64.div_ceil(input_unit);
    if chunks * input_unit.max(output_unit) > MAX_FFT_FRAMES {
        return Err(AudioLoadError::InvalidSampleRate);
    }
    Ok(())
}

// Chunked decoding has no resident-allocation frame cap. Bound the total only
// by the representable stream length, without changing the resident decoder.
fn chunked_output_frames(
    input: u64,
    input_rate: u32,
    output_rate: u32,
) -> Result<u64, AudioLoadError> {
    let frames = (u128::from(input) * u128::from(output_rate)).div_ceil(u128::from(input_rate));
    u64::try_from(frames).map_err(|_| AudioLoadError::TooLong)
}

/// Band-limited (FFT, rubato) sample-rate conversion for imported files.
/// Runs on the loader thread. Output length is `ceil(len * out / in)` and
/// the filter delay is removed, so clip timing is unchanged.
pub fn resample_band_limited(
    input: &[StereoFrame],
    input_rate: u32,
    output_rate: u32,
) -> Result<Vec<StereoFrame>, AudioLoadError> {
    use rubato::Resampler;
    if input_rate == 0 || output_rate == 0 {
        return Err(AudioLoadError::InvalidSampleRate);
    }
    if input.is_empty() || input_rate == output_rate {
        return Ok(input.to_vec());
    }
    let frames = (input.len() as u128 * u128::from(output_rate)).div_ceil(u128::from(input_rate));
    let frames = usize::try_from(frames).map_err(|_| AudioLoadError::TooLong)?;
    if frames > MAX_FRAMES {
        return Err(AudioLoadError::TooLong);
    }
    let mut resampler =
        rubato::FftFixedInOut::<f32>::new(input_rate as usize, output_rate as usize, 4096, 2)
            .map_err(|_| AudioLoadError::InvalidSampleRate)?;
    let chunk_in = resampler.input_frames_next();
    let chunk_out = resampler.output_frames_next();
    let delay = resampler.output_delay();
    let mut wave_in = vec![vec![0.0_f32; chunk_in]; 2];
    let mut wave_out = vec![vec![0.0_f32; chunk_out]; 2];
    let mut output = Vec::with_capacity(frames + chunk_out);
    let mut position = 0;
    // Keep feeding (zeros after the end) until the delayed tail is out.
    while output.len() < frames + delay {
        let (left, right) = wave_in.split_at_mut(1);
        for (index, (l, r)) in left[0].iter_mut().zip(right[0].iter_mut()).enumerate() {
            let frame = input.get(position + index).copied().unwrap_or_default();
            *l = frame.left;
            *r = frame.right;
        }
        position += chunk_in;
        resampler
            .process_into_buffer(&wave_in, &mut wave_out, None)
            .map_err(|error| AudioLoadError::Decode(format!("resample: {error}")))?;
        output.extend(
            wave_out[0]
                .iter()
                .zip(&wave_out[1])
                .map(|(&left, &right)| StereoFrame { left, right }),
        );
    }
    output.drain(..delay);
    output.truncate(frames);
    Ok(output)
}

#[cfg(test)]
fn resample_linear(
    input: &[StereoFrame],
    input_rate: u32,
    output_rate: u32,
) -> Result<Vec<StereoFrame>, AudioLoadError> {
    if input_rate == 0 || output_rate == 0 {
        return Err(AudioLoadError::InvalidSampleRate);
    }
    if input.is_empty() {
        return Ok(Vec::new());
    }
    let frames = (input.len() as u128 * u128::from(output_rate)).div_ceil(u128::from(input_rate));
    let frames = usize::try_from(frames).map_err(|_| AudioLoadError::TooLong)?;
    if frames > MAX_FRAMES {
        return Err(AudioLoadError::TooLong);
    }
    let ratio = input_rate as f64 / output_rate as f64;
    let mut output = Vec::with_capacity(frames);
    for sample in 0..frames {
        let position = sample as f64 * ratio;
        let start = (position.floor() as usize).min(input.len() - 1);
        let end = start.saturating_add(1).min(input.len() - 1);
        let frac = (position - start as f64).clamp(0.0, 1.0) as f32;
        output.push(StereoFrame {
            left: input[start].left + frac * (input[end].left - input[start].left),
            right: input[start].right + frac * (input[end].right - input[start].right),
        });
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_chunked_lengths_are_not_limited_by_resident_cap() {
        let long_96k = 96_000_u64 * 60 * 60;
        assert!(long_96k > MAX_FRAMES as u64);
        assert_eq!(
            chunked_output_frames(long_96k, 96_000, 96_000).unwrap(),
            long_96k
        );
        assert_eq!(
            chunked_output_frames(long_96k, 96_000, 48_000).unwrap(),
            48_000 * 60 * 60
        );
        assert_eq!(chunked_output_frames(1, 48_000, 44_100).unwrap(), 1);
        assert!(matches!(
            chunked_output_frames(u64::MAX, 1, u32::MAX),
            Err(AudioLoadError::TooLong)
        ));
    }

    // This scans 345.6 MB of sparse PCM; run explicitly for long-file changes.
    #[test]
    #[ignore = "long-file integration check"]
    fn media_chunked_decodes_past_resident_limit_at_96khz() {
        use std::io::Write;

        let path = std::env::temp_dir().join(format!(
            "rusty-long-chunk-{}-{:?}.wav",
            std::process::id(),
            std::thread::current().id()
        ));
        let frames = MAX_FRAMES as u32 + 1;
        let data_bytes = frames * 2;
        let mut file = File::create(&path).unwrap();
        file.write_all(b"RIFF").unwrap();
        file.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
        file.write_all(b"WAVEfmt ").unwrap();
        file.write_all(&16_u32.to_le_bytes()).unwrap();
        file.write_all(&1_u16.to_le_bytes()).unwrap();
        file.write_all(&1_u16.to_le_bytes()).unwrap();
        file.write_all(&96_000_u32.to_le_bytes()).unwrap();
        file.write_all(&192_000_u32.to_le_bytes()).unwrap();
        file.write_all(&2_u16.to_le_bytes()).unwrap();
        file.write_all(&16_u16.to_le_bytes()).unwrap();
        file.write_all(b"data").unwrap();
        file.write_all(&data_bytes.to_le_bytes()).unwrap();
        file.set_len(u64::from(data_bytes) + 44).unwrap();
        drop(file);
        let mut seen = 0_u64;
        let result = decode_to_chunks(&path, 96_000, |chunk| {
            seen += chunk.len() as u64;
            Ok(())
        });
        std::fs::remove_file(path).unwrap();
        assert_eq!(result.unwrap(), u64::from(frames));
        assert_eq!(seen, u64::from(frames));
    }

    #[test]
    fn media_chunked_decode_matches_resident_pcm() {
        use std::io::Write;

        let path =
            std::env::temp_dir().join(format!("rusty-chunk-parity-{}.wav", std::process::id()));
        for &(input_rate, output_rate, channels) in &[
            (48_000_u32, 48_000_u32, 1_u16),
            (48_000, 48_000, 2),
            (44_100, 48_000, 2),
            (48_000, 44_100, 2),
        ] {
            for frames in [1_u32, 4096, 4097, 12_345] {
                let data_bytes = frames * u32::from(channels) * 2;
                let mut file = File::create(&path).unwrap();
                file.write_all(b"RIFF").unwrap();
                file.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
                file.write_all(b"WAVEfmt ").unwrap();
                file.write_all(&16_u32.to_le_bytes()).unwrap();
                file.write_all(&1_u16.to_le_bytes()).unwrap();
                file.write_all(&channels.to_le_bytes()).unwrap();
                file.write_all(&input_rate.to_le_bytes()).unwrap();
                file.write_all(&(input_rate * u32::from(channels) * 2).to_le_bytes())
                    .unwrap();
                file.write_all(&(channels * 2).to_le_bytes()).unwrap();
                file.write_all(&16_u16.to_le_bytes()).unwrap();
                file.write_all(b"data").unwrap();
                file.write_all(&data_bytes.to_le_bytes()).unwrap();
                for n in 0..frames {
                    for ch in 0..channels {
                        let sample = ((n * 71 + u32::from(ch) * 13_577) as i16).to_le_bytes();
                        file.write_all(&sample).unwrap();
                    }
                }
                drop(file);
                let Source::Samples {
                    frames: expected, ..
                } = decode_to_source(&path, output_rate, 0).unwrap()
                else {
                    unreachable!()
                };
                let mut actual = Vec::new();
                let count = decode_to_chunks(&path, output_rate, |chunk| {
                    actual.extend_from_slice(chunk);
                    Ok(())
                })
                .unwrap();
                assert_eq!(count as usize, expected.len());
                assert_eq!(actual.len(), expected.len());
                for (a, b) in actual.iter().zip(expected.iter()) {
                    assert_eq!(
                        (a.left.to_bits(), a.right.to_bits()),
                        (b.left.to_bits(), b.right.to_bits()),
                        "{input_rate} -> {output_rate}, channels={channels}, frames={frames}"
                    );
                }
            }
        }
        std::fs::remove_file(path).unwrap();
    }

    /// THD+N of a 1 kHz sine after conversion, in dB: residual after
    /// removing the best-fit 1 kHz sine, relative to that sine. Edges skipped.
    fn thd_n_db(output: &[StereoFrame], rate: u32) -> f64 {
        // A whole number of periods keeps the sin/cos projection exact.
        let period = (f64::from(rate) / 1000.0) as usize;
        let len = (output.len() - 8192) / period * period;
        let body = &output[4096..4096 + len];
        let w = 2.0 * std::f64::consts::PI * 1000.0 / f64::from(rate);
        let (mut a, mut b) = (0.0, 0.0);
        for (n, frame) in body.iter().enumerate() {
            let t = (n + 4096) as f64 * w;
            a += f64::from(frame.left) * t.sin();
            b += f64::from(frame.left) * t.cos();
        }
        a *= 2.0 / body.len() as f64;
        b *= 2.0 / body.len() as f64;
        let (mut signal, mut residual) = (0.0, 0.0);
        for (n, frame) in body.iter().enumerate() {
            let t = (n + 4096) as f64 * w;
            let fit = a * t.sin() + b * t.cos();
            signal += fit * fit;
            residual += (f64::from(frame.left) - fit).powi(2);
        }
        10.0 * (residual / signal).log10()
    }

    /// `cargo test -p daw-engine --release --lib resample_speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn resample_speed() {
        let input = vec![
            StereoFrame {
                left: 0.1,
                right: -0.1
            };
            44_100 * 600
        ];
        let t = std::time::Instant::now();
        resample_band_limited(&input, 44_100, 48_000).unwrap();
        let band = t.elapsed();
        let t = std::time::Instant::now();
        resample_linear(&input, 44_100, 48_000).unwrap();
        println!(
            "10 min stereo 44.1->48 kHz: band-limited {band:?}, linear {:?}",
            t.elapsed()
        );
    }

    #[test]
    fn band_limited_resampler_is_clean_and_keeps_length_and_timing() {
        let input: Vec<StereoFrame> = (0..44_100 * 2)
            .map(|n| {
                let v =
                    (2.0 * std::f64::consts::PI * 1000.0 * n as f64 / 44_100.0).sin() as f32 * 0.5;
                StereoFrame { left: v, right: -v }
            })
            .collect();
        let sinc = resample_band_limited(&input, 44_100, 48_000).unwrap();
        let linear = resample_linear(&input, 44_100, 48_000).unwrap();
        assert_eq!(sinc.len(), linear.len());
        assert_eq!(sinc.len(), 96_000);
        let sinc_db = thd_n_db(&sinc, 48_000);
        let linear_db = thd_n_db(&linear, 48_000);
        println!(
            "THD+N 1 kHz 44.1->48 kHz: band-limited {sinc_db:.1} dB, linear {linear_db:.1} dB"
        );
        assert!(sinc_db < -90.0, "band-limited THD+N {sinc_db:.1} dB");
        assert!(linear_db > sinc_db + 20.0);
        // No delay: the first peak sits where the ideal sine has it.
        let w = 2.0 * std::f64::consts::PI * 1000.0 / 48_000.0;
        for n in [1000_usize, 50_000] {
            let ideal = ((n as f64 * w).sin() * 0.5) as f32;
            assert!(
                (sinc[n].left - ideal).abs() < 1e-3,
                "sample {n}: {} vs {ideal}",
                sinc[n].left
            );
            assert!(
                (sinc[n].right + ideal).abs() < 1e-3,
                "channels stay separate"
            );
        }
    }

    #[test]
    fn linear_resampler_keeps_endpoints_and_channel_separation() {
        let input = vec![
            StereoFrame {
                left: 0.0,
                right: 1.0,
            },
            StereoFrame {
                left: 1.0,
                right: 0.0,
            },
        ];
        let output = resample_linear(&input, 24_000, 48_000).unwrap();
        assert_eq!(output.len(), 4);
        assert_eq!(output[0], input[0]);
        assert_eq!(
            output[1],
            StereoFrame {
                left: 0.5,
                right: 0.5
            }
        );
        assert_eq!(output[2], input[1]);
        assert_eq!(output[3], input[1]);
    }

    #[test]
    fn decode_real_mono_pcm_wav_into_stereo_source() {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!(
            "rust-daw-test-{}-{:?}.wav",
            std::process::id(),
            std::thread::current().id()
        ));
        let pcm = [0_i16, 16384, -16384, 0];
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36_u32 + pcm.len() as u32 * 2).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes()); // PCM format
        bytes.extend_from_slice(&1_u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&48_000_u32.to_le_bytes());
        bytes.extend_from_slice(&96_000_u32.to_le_bytes()); // bytes/sec
        bytes.extend_from_slice(&2_u16.to_le_bytes()); // block align
        bytes.extend_from_slice(&16_u16.to_le_bytes()); // bits/sample
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(pcm.len() as u32 * 2).to_le_bytes());
        for sample in pcm {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::File::create(&path)
            .unwrap()
            .write_all(&bytes)
            .unwrap();
        let result = decode_to_source(&path, 48_000, 32);
        let _ = std::fs::remove_file(path);
        let Source::Samples {
            frames,
            start_frame,
        } = result.unwrap()
        else {
            panic!("expected RAM stereo buffer");
        };
        assert_eq!(start_frame, 32);
        assert_eq!(frames.len(), 4);
        assert!((frames[1].left - 0.5).abs() < 0.0001);
        assert_eq!(frames[1].left, frames[1].right);
        assert!((frames[2].left + 0.5).abs() < 0.0001);
    }

    #[test]
    fn bad_sample_rate_rejected_before_io() {
        assert!(matches!(
            decode_to_source(Path::new("/does/not/exist.wav"), 0, 0),
            Err(AudioLoadError::InvalidSampleRate)
        ));
    }
}
