// SPDX-License-Identifier: GPL-3.0-or-later
//! MULTI-SAMPLER: plays an SFZ multisample instrument.
//!
//! [`load_multisample`] runs on a worker thread. It parses the SFZ with
//! `daw_core::sfz`, decodes every referenced sample once (in parallel) into
//! 16-bit interleaved memory at the file's own rate, and builds a key index.
//! [`MultiSamplerInstrument`] then plays it on the audio thread without
//! allocating, locking or touching the file system: zones are chosen from
//! the prebuilt per-key lists, voices live in a fixed array, and pitch and
//! sample-rate conversion happen together through a playback step.
//!
//! Supported: key and velocity ranges, velocity crossfades, round robins
//! (`seq_*` and `lorand`/`hirand`), release triggers with `rt_decay`, the
//! sustain pedal (CC64, including `locc64`/`hicc64` pedal-noise regions),
//! keyswitches (`sw_last`), choke groups (`group`/`off_by`), loops (from the
//! SFZ or the WAV `smpl` chunk), offsets, the DAHDSR amplitude envelope,
//! tuning, volume, pan and velocity tracking, MIDI CC conditions
//! (`loccN`/`hiccN`), `set_ccN`/`set_hdccN` starting values and controller
//! modulation of amplitude and pan (applied at block boundaries) and of
//! velocity tracking and release (read when a note starts). Everything else an
//! SFZ asks for is listed in [`MultiSampleSet::unsupported`].

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use daw_core::sfz::{CcSource, LoopMode, SfzRegion, Trigger, conventional_cc};
use symphonia::core::{
    audio::SampleBuffer, codecs::DecoderOptions, errors::Error as SymphoniaError,
    formats::FormatOptions, io::MediaSourceStream, meta::MetadataOptions, probe::Hint,
};
use symphonia::default::{get_codecs, get_probe};

use crate::Instrument;
use crate::drum_rack::{pan_gains, smoothing};

/// Voice slots. The audible limit is `MultiSampleSet::polyphony`; the extra
/// slots let stolen voices fade out instead of clicking.
const SLOTS: usize = 160;
const DEFAULT_POLYPHONY: usize = 96;
/// Fade used when a voice is stolen or choked with `off_mode=fast`.
const FAST_FADE_S: f32 = 0.004;
const SILENT: f32 = 1.0e-4;
/// Bound pathological CC modulation products to avoid non-finite DSP values.
/// This still permits 120 dB of gain, far beyond ordinary SFZ modulation.
const MAX_CC_AMPLITUDE: f32 = 1_000_000.0;
/// Largest sample accepted: 10 minutes at 96 kHz.
const MAX_SAMPLE_FRAMES: usize = 10 * 60 * 96_000;
/// Largest file the plain WAV fallback reads into memory: the longest sample
/// in stereo 64-bit float, plus 1 MiB for headers and metadata. It caps file
/// bytes, so a long file with more channels can be refused.
const MAX_PLAIN_WAV_BYTES: u64 = MAX_SAMPLE_FRAMES as u64 * 16 + 1024 * 1024;
/// Starting value of the realtime random generator. `reset` restores it so a
/// saved performance renders the same audio every time.
const RNG_SEED: u32 = 0x1234_5678;

/// One decoded sample file.
#[derive(Debug)]
pub struct ZoneSample {
    pub path: PathBuf,
    /// Interleaved 16-bit audio, `channels` per frame.
    pub data: Arc<[i16]>,
    pub channels: usize,
    pub rate: u32,
    pub frames: usize,
    /// Loop points from the WAV `smpl` chunk, in frames.
    pub file_loop: Option<(u64, u64)>,
}

/// A region ready for playback.
#[derive(Debug, Clone)]
pub struct Zone {
    pub region: SfzRegion,
    pub sample: usize,
    gain_db_lin: f32,
    pan: (f32, f32),
}

/// A loaded instrument, shared read-only with the audio thread.
#[derive(Debug, Default)]
pub struct MultiSampleSet {
    pub name: String,
    pub zones: Vec<Zone>,
    pub samples: Vec<ZoneSample>,
    /// Attack-trigger zone indices per MIDI key.
    attack_by_key: Vec<Vec<u32>>,
    /// Release-trigger zone indices per MIDI key.
    release_by_key: Vec<Vec<u32>>,
    /// Zones triggered by the sustain pedal (`on_locc64`/`on_hicc64`).
    pedal_zones: Vec<u32>,
    /// Whether the file draws its own amplitude curve for CC7 and for CC11.
    own_level_curve: [bool; 2],
    pub sw_range: Option<(u8, u8)>,
    pub sw_default: Option<u8>,
    /// Starting MIDI controller values from the SFZ's `set_ccN`, in file order.
    pub set_cc: Vec<(u8, u8)>,
    pub polyphony: usize,
    /// Bytes of decoded audio held in memory.
    pub memory_bytes: usize,
    /// SFZ opcodes this engine ignores, with how often they appear.
    pub unsupported: BTreeMap<String, usize>,
    pub approximations: Vec<String>,
    /// Samples the SFZ names that could not be read; their zones are dropped.
    pub missing: Vec<String>,
}

impl MultiSampleSet {
    /// The instrument's own level for CC7 or CC11 at `value`. A file that
    /// draws a volume curve for the controller replaces it, as in sfizz;
    /// both together would turn the instrument down twice.
    fn cc_level(&self, controller: u8, value: u8) -> f32 {
        if self.own_level_curve[usize::from(controller == 11)] {
            1.0
        } else {
            cc_gain(value)
        }
    }

    pub fn region_count(&self) -> usize {
        self.zones.len()
    }

    /// The value a controller has before any MIDI arrives: the SFZ's
    /// `set_ccN` (last one wins), else the engine's conventional default.
    pub fn default_cc(&self, controller: u8) -> u8 {
        self.set_cc
            .iter()
            .rev()
            .find(|(cc, _)| *cc == controller)
            .map_or(conventional_cc(controller), |(_, value)| *value)
    }

    fn index(&mut self) {
        self.attack_by_key = vec![Vec::new(); 128];
        self.release_by_key = vec![Vec::new(); 128];
        self.pedal_zones.clear();
        self.own_level_curve = [7, 11].map(|cc| {
            self.zones
                .iter()
                .flat_map(|zone| &zone.region.amplitude_oncc)
                .any(|source| source.cc == cc && source.curve != 0)
        });
        for (index, zone) in self.zones.iter().enumerate() {
            let r = &zone.region;
            if r.on_cc64.is_some() {
                self.pedal_zones.push(index as u32);
                continue;
            }
            for key in r.lokey..=r.hikey.min(127) {
                let list = if r.trigger == Trigger::Release {
                    &mut self.release_by_key
                } else {
                    &mut self.attack_by_key
                };
                list[usize::from(key)].push(index as u32);
            }
        }
    }

    /// Build a set from already-decoded samples (used by tests).
    pub fn from_parts(
        name: &str,
        regions: Vec<(SfzRegion, usize)>,
        samples: Vec<ZoneSample>,
    ) -> Self {
        let mut set = Self {
            name: name.into(),
            polyphony: DEFAULT_POLYPHONY,
            samples,
            ..Self::default()
        };
        set.zones = regions
            .into_iter()
            .map(|(region, sample)| Zone::new(region, sample))
            .collect();
        set.memory_bytes = set.samples.iter().map(|s| s.data.len() * 2).sum();
        set.index();
        set
    }
}

impl Zone {
    fn new(region: SfzRegion, sample: usize) -> Self {
        let gain_db_lin = 10.0_f32.powf(region.volume / 20.0);
        let pan = pan_gains(region.pan / 100.0);
        Self {
            region,
            sample,
            gain_db_lin,
            pan,
        }
    }

    /// Amplitude multiplier and pan gains for the current controller state.
    /// Amplitude sources multiply (sfizz's multiplicative amplitude target),
    /// so a controller at 0 silences the zone; pan sources add to the region
    /// pan (sfizz's additive pan target) before clamping.
    fn cc_modulation(&self, cc: &[u8; 128]) -> (f32, (f32, f32)) {
        let region = &self.region;
        if region.amplitude_oncc.is_empty() && region.pan_oncc.is_empty() {
            return (1.0, self.pan);
        }
        let level = |source: &CcSource| source.level(cc[usize::from(source.cc)]);
        let mut amplitude = 1.0_f32;
        let mut wide_required = false;
        for source in &region.amplitude_oncc {
            let previous = amplitude;
            let level = level(source);
            amplitude *= level * (source.amount / 100.0);
            if !amplitude.is_finite()
                || amplitude.is_subnormal()
                || (amplitude == 0.0 && previous != 0.0 && level != 0.0 && source.amount != 0.0)
            {
                wide_required = true;
                break;
            }
        }
        if wide_required {
            // Recompute extreme products with wider arithmetic.
            // Check every factor for zero so infinity followed by silence
            // cannot turn into NaN. Normal modulation stays on the f32 path.
            let mut wide = 1.0_f64;
            let mut scale_steps = 0_i32;
            const SCALE: f64 = 1.0e150;
            for source in &region.amplitude_oncc {
                let factor = f64::from(level(source)) * (f64::from(source.amount) / 100.0);
                if factor == 0.0 || !factor.is_finite() {
                    wide = 0.0;
                    break;
                }
                wide *= factor;
                // Preserve cancellation between very large and small factors.
                if wide.abs() >= SCALE {
                    wide /= SCALE;
                    scale_steps += 1;
                } else if wide.abs() <= 1.0 / SCALE {
                    wide *= SCALE;
                    scale_steps -= 1;
                }
            }
            let limit = f64::from(MAX_CC_AMPLITUDE);
            while scale_steps > 0 && wide != 0.0 {
                if wide.abs() > limit / SCALE {
                    wide = wide.signum() * limit;
                    break;
                }
                wide *= SCALE;
                scale_steps -= 1;
            }
            while scale_steps < 0 && wide != 0.0 {
                wide /= SCALE;
                scale_steps += 1;
            }
            amplitude = wide.clamp(-limit, limit) as f32;
        } else {
            amplitude = amplitude.clamp(-MAX_CC_AMPLITUDE, MAX_CC_AMPLITUDE);
        }
        let mut pan = region.pan / 100.0;
        for source in &region.pan_oncc {
            pan += level(source) * (source.amount / 100.0);
        }
        (amplitude, pan_gains(pan.clamp(-1.0, 1.0)))
    }
}

/// Gain of a MIDI volume controller value, the engine's existing CC7/CC11 law.
fn cc_gain(value: u8) -> f32 {
    let normal = f32::from(value) / 127.0;
    normal * normal
}

/// Read loop points from a WAV file's `smpl` chunk without decoding it.
fn wav_loop_points(path: &Path) -> Option<(u64, u64)> {
    let mut file = File::open(path).ok()?;
    let mut head = [0_u8; 12];
    file.read_exact(&mut head).ok()?;
    if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        return None;
    }
    loop {
        let mut chunk = [0_u8; 8];
        file.read_exact(&mut chunk).ok()?;
        let size = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]) as u64;
        if &chunk[0..4] == b"smpl" {
            let mut body = vec![0_u8; size.min(4096) as usize];
            file.read_exact(&mut body).ok()?;
            let word = |at: usize| {
                body.get(at..at + 4)
                    .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64)
            };
            let loops = word(28)?;
            if loops == 0 {
                return None;
            }
            let (start, end) = (word(36 + 8)?, word(36 + 12)?);
            return (end > start).then_some((start, end));
        }
        file.seek(SeekFrom::Current((size + (size & 1)) as i64))
            .ok()?;
    }
}

/// Decode a sample file to interleaved i16 at its own rate.
pub fn decode_zone_sample(path: &Path) -> Result<ZoneSample, String> {
    let _shared = crate::process::shared_scope();
    let decoded = crate::audio_file::contained(|| decode_with_symphonia(path))
        .unwrap_or_else(|error| Err(format!("{}: {error}", path.display())));
    decoded.or_else(|error| {
        let is_wav = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("wav"));
        if !is_wav {
            return Err(error);
        }
        decode_plain_wav(path).map_err(|fallback| match fallback {
            PlainWavError::TooLarge => format!(
                "{}: sample file too large (limit {} MiB)",
                path.display(),
                MAX_PLAIN_WAV_BYTES >> 20
            ),
            // Any other failure: Symphonia's error says more.
            PlainWavError::Other => error,
        })
    })
}

#[derive(Debug)]
enum PlainWavError {
    TooLarge,
    Other,
}

/// Read a whole file of at most `limit` bytes. The reported length refuses
/// early; the read is bounded too, as a file can grow and a device reports 0.
fn read_capped(source: impl Read, reported: u64, limit: u64) -> Result<Vec<u8>, PlainWavError> {
    if reported > limit {
        return Err(PlainWavError::TooLarge);
    }
    let mut bytes = Vec::new();
    source
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| PlainWavError::Other)?;
    if bytes.len() as u64 > limit {
        return Err(PlainWavError::TooLarge);
    }
    Ok(bytes)
}

/// Fallback for WAV files with a non-standard header that symphonia rejects
/// (for example a 20-byte PCM `fmt ` chunk, common in VCSL). Reads PCM
/// 8/16/24/32-bit and 32/64-bit float, mono or more channels (first two kept).
fn decode_plain_wav(path: &Path) -> Result<ZoneSample, PlainWavError> {
    let other = |_: std::io::Error| PlainWavError::Other;
    let file = File::open(path).map_err(other)?;
    let reported = file.metadata().map_err(other)?.len();
    let bytes = read_capped(file, reported, MAX_PLAIN_WAV_BYTES)?;
    parse_plain_wav(path, &bytes).map_err(|_| PlainWavError::Other)
}

fn parse_plain_wav(path: &Path, bytes: &[u8]) -> Result<ZoneSample, String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a RIFF WAVE file".into());
    }
    let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
    let u32_at =
        |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    let mut fmt: Option<(u16, usize, u32, usize)> = None;
    let mut data: Option<&[u8]> = None;
    let mut i = 12;
    while i + 8 <= bytes.len() {
        let id = &bytes[i..i + 4];
        let size = u32_at(i + 4) as usize;
        let body = &bytes[i + 8..(i + 8 + size).min(bytes.len())];
        if id == b"fmt " && body.len() >= 16 {
            let mut tag = u16_at(i + 8);
            if tag == 0xFFFE && body.len() >= 26 {
                tag = u16_at(i + 8 + 24);
            }
            fmt = Some((
                tag,
                u16_at(i + 10) as usize,
                u32_at(i + 12),
                u16_at(i + 22) as usize,
            ));
        } else if id == b"data" {
            data = Some(body);
        }
        i += 8 + size + (size & 1);
    }
    let (tag, file_channels, rate, bits) = fmt.ok_or("no fmt chunk")?;
    let data = data.ok_or("no data chunk")?;
    if file_channels == 0 || rate == 0 || bits == 0 || bits % 8 != 0 {
        return Err("unsupported WAV format".into());
    }
    let width = bits / 8;
    let channels = file_channels.min(2);
    let to_f32 = |s: &[u8]| -> Option<f32> {
        Some(match (tag, width) {
            (1, 1) => (f32::from(s[0]) - 128.0) / 128.0,
            (1, 2) => f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.0,
            (1, 3) => (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8_388_608.0,
            (1, 4) => i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0,
            (3, 4) => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
            (3, 8) => f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]) as f32,
            _ => return None,
        })
    };
    let frame_bytes = width * file_channels;
    let frames = data.len() / frame_bytes;
    if frames == 0 || frames > MAX_SAMPLE_FRAMES {
        return Err("no audio or sample too long".into());
    }
    let mut out = Vec::with_capacity(frames * channels);
    for frame in data.chunks_exact(frame_bytes) {
        for ch in 0..channels {
            let v = to_f32(&frame[ch * width..(ch + 1) * width])
                .ok_or("unsupported WAV sample format")?;
            out.push((v.clamp(-1.0, 1.0) * 32767.0).round() as i16);
        }
    }
    Ok(ZoneSample {
        path: path.to_path_buf(),
        data: out.into(),
        channels,
        rate,
        frames,
        file_loop: wav_loop_points(path),
    })
}

fn decode_with_symphonia(path: &Path) -> Result<ZoneSample, String> {
    let file = File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("{}: {e}", path.display()))?
        .format;
    let track = format.default_track().ok_or("no audio track")?;
    let track_id = track.id;
    let rate = track
        .codec_params
        .sample_rate
        .ok_or("unknown sample rate")?;
    let mut decoder = get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| e.to_string())?;
    let mut data: Vec<i16> = Vec::new();
    let mut channels = 0_usize;
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(error) => return Err(error.to_string()),
        };
        let count = decoded.spec().channels.count();
        if channels == 0 {
            channels = count.clamp(1, 2);
        }
        let mut buffer = SampleBuffer::<f32>::new(decoded.capacity() as u64, *decoded.spec());
        buffer.copy_interleaved_ref(decoded);
        for frame in buffer.samples().chunks_exact(count.max(1)) {
            for ch in 0..channels {
                let v = frame.get(ch).copied().unwrap_or(frame[0]);
                data.push((v.clamp(-1.0, 1.0) * 32767.0).round() as i16);
            }
        }
        if data.len() / channels.max(1) > MAX_SAMPLE_FRAMES {
            return Err(format!("{}: sample too long", path.display()));
        }
    }
    if channels == 0 || data.is_empty() {
        return Err(format!("{}: no audio", path.display()));
    }
    let frames = data.len() / channels;
    let file_loop = if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
    {
        wav_loop_points(path)
    } else {
        None
    };
    Ok(ZoneSample {
        path: path.to_path_buf(),
        data: data.into(),
        channels,
        rate,
        frames,
        file_loop,
    })
}

/// Progress of a load: samples done and total.
#[derive(Debug, Default)]
pub struct LoadProgress {
    pub done: AtomicUsize,
    pub total: AtomicUsize,
}

/// Parse `sfz_path` and decode everything it plays. `boundary`, when given,
/// is a folder every sample must stay inside (the content pack).
pub fn load_multisample(
    sfz_path: &Path,
    boundary: Option<&Path>,
    progress: &LoadProgress,
) -> Result<MultiSampleSet, String> {
    // The audio callback reads the regions, with their own lists.
    let _shared = crate::process::shared_scope();
    let dir = sfz_path.parent().unwrap_or(Path::new("."));
    let mut parsed = crate::sfz_file::parse_sfz_file(sfz_path)?;
    // A Rusty track is one MIDI channel, so regions that only answer other
    // channels (per-string layers of a guitar, say) can never play. Leave them
    // out rather than decode audio nobody hears, and say so.
    let before = parsed.regions.len();
    parsed.regions.retain(|r| r.lochan <= 1 && r.hichan >= 1);
    let skipped = before - parsed.regions.len();
    if skipped > 0 {
        parsed.approximations.push(format!(
            "{skipped} regions answer only MIDI channels 2-16; tracks play channel 1, so they are not loaded"
        ));
    }
    let canonical_boundary = boundary.and_then(|b| b.canonicalize().ok());
    let mut paths: Vec<String> = parsed.regions.iter().map(|r| r.sample.clone()).collect();
    paths.sort();
    paths.dedup();
    progress.total.store(paths.len(), Ordering::Relaxed);
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(1, 8);
    let next = AtomicUsize::new(0);
    let results: Vec<std::sync::Mutex<Option<Result<ZoneSample, String>>>> =
        paths.iter().map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(rel) = paths.get(i) else { break };
                    let full = dir.join(rel);
                    let inside = match (&canonical_boundary, full.canonicalize()) {
                        (Some(b), Ok(c)) => c.starts_with(b),
                        (None, _) => true,
                        (Some(_), Err(_)) => true, // missing file: reported by decode
                    };
                    let result = if inside {
                        decode_zone_sample(&full)
                    } else {
                        Err(format!("{rel}: outside the content pack"))
                    };
                    if let Ok(mut slot) = results[i].lock() {
                        *slot = Some(result);
                    }
                    progress.done.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });
    let mut set = MultiSampleSet {
        name: sfz_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        polyphony: parsed
            .polyphony
            .map_or(DEFAULT_POLYPHONY, |p| (p as usize).clamp(8, SLOTS - 16)),
        set_cc: parsed.set_cc,
        unsupported: parsed.unsupported,
        approximations: parsed.approximations,
        ..MultiSampleSet::default()
    };
    let mut slot_of: HashMap<String, usize> = HashMap::new();
    for (rel, result) in paths.iter().zip(results) {
        match result.into_inner().ok().flatten() {
            Some(Ok(sample)) => {
                slot_of.insert(rel.clone(), set.samples.len());
                set.samples.push(sample);
            }
            Some(Err(error)) => set.missing.push(error),
            None => set.missing.push(format!("{rel}: not loaded")),
        }
    }
    for region in parsed.regions {
        if let Some(&sample) = slot_of.get(&region.sample) {
            set.zones.push(Zone::new(region, sample));
        }
    }
    if set.zones.is_empty() {
        return Err(format!(
            "{}: no playable regions ({} samples missing{})",
            sfz_path.display(),
            set.missing.len(),
            set.missing
                .first()
                .map_or(String::new(), |first| format!(", first: {first}"))
        ));
    }
    set.sw_range = parsed.sw_lokey.zip(parsed.sw_hikey);
    set.sw_default = parsed.sw_default;
    set.memory_bytes = set.samples.iter().map(|s| s.data.len() * 2).sum();
    set.index();
    Ok(set)
}

// ------------------------------------------------------------------ realtime

/// Parameters the UI can change while the instrument plays.
#[derive(Debug)]
pub struct MultiSamplerShared {
    gain: AtomicU32,
    tune_st: AtomicU32,
    release_scale: AtomicU32,
    velocity_sens: AtomicU32,
    /// Voices sounding, for the UI.
    pub active_voices: AtomicUsize,
}

pub type MultiSamplerHandle = Arc<MultiSamplerShared>;

impl MultiSamplerShared {
    pub fn new(state: &daw_core::MultiSamplerState) -> MultiSamplerHandle {
        let shared = crate::process::shared(|| {
            Arc::new(Self {
                gain: AtomicU32::new(0),
                tune_st: AtomicU32::new(0),
                release_scale: AtomicU32::new(0),
                velocity_sens: AtomicU32::new(0),
                active_voices: AtomicUsize::new(0),
            })
        });
        shared.set(state);
        shared
    }

    pub fn set(&self, state: &daw_core::MultiSamplerState) {
        use daw_core::rack_params::MultiSamplerParam as P;
        let put = |cell: &AtomicU32, v: f32| cell.store(v.to_bits(), Ordering::Relaxed);
        let clamp = |param: P, value: f32| {
            let (min, max) = param.range();
            value.clamp(min, max)
        };
        put(&self.gain, clamp(P::Gain, state.gain));
        put(&self.tune_st, clamp(P::Tune, state.tune_st));
        put(
            &self.release_scale,
            clamp(P::ReleaseScale, state.release_scale),
        );
        put(&self.velocity_sens, clamp(P::Velocity, state.velocity_sens));
    }

    fn get(cell: &AtomicU32) -> f32 {
        f32::from_bits(cell.load(Ordering::Relaxed))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Delay,
    Attack,
    Hold,
    Decay,
    Sustain,
    Release,
}

#[derive(Clone, Copy, Debug, Default)]
struct Voice {
    active: bool,
    zone: u32,
    note: u8,
    /// Key is down.
    held: bool,
    /// Key released while the pedal is down.
    pedal: bool,
    pos: f64,
    base_step: f64,
    end: f64,
    loop_start: f64,
    loop_end: f64,
    looping: bool,
    /// Loop only while the key is held (`loop_sustain`).
    loop_sustain: bool,
    one_shot: bool,
    gain: f32,
    env: f32,
    stage: Stage,
    stage_left: f32,
    attack_step: f32,
    decay_coef: f32,
    sustain: f32,
    release_coef: f32,
    fade: f32,
    fade_step: f32,
    age: u64,
    group: i64,
    off_by: Option<i64>,
    off_fast: bool,
}

/// The realtime instrument.
pub struct MultiSamplerInstrument {
    rate: f32,
    set: Arc<MultiSampleSet>,
    shared: MultiSamplerHandle,
    overrides: [Option<f32>; 4],
    voices: Box<[Voice; SLOTS]>,
    clock: u64,
    /// Per-key round-robin counters.
    seq: [u32; 128],
    /// Velocity and start time of each held key, for release triggers.
    key_vel: [u8; 128],
    key_on_at: [u64; 128],
    keys_down: u32,
    switch: Option<u8>,
    pedal: bool,
    /// Current MIDI controller values; `set_ccN` gives the starting state.
    cc: [u8; 128],
    /// Controller state `reset` restores.
    initial_cc: [u8; 128],
    bend: f32,
    volume: f32,
    expression: f32,
    rng: u32,
    smooth: f32,
    level: f32,
    frames_rendered: u64,
    /// False proves there are no active voices to scan.
    sounding: bool,
}

impl std::fmt::Debug for MultiSamplerInstrument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MultiSamplerInstrument")
            .field("name", &self.set.name)
            .field("zones", &self.set.zones.len())
            .finish_non_exhaustive()
    }
}

impl MultiSamplerInstrument {
    pub fn new(sample_rate: u32, set: Arc<MultiSampleSet>, shared: MultiSamplerHandle) -> Self {
        let rate = sample_rate.max(1) as f32;
        let switch = set.sw_default;
        let mut cc = [0_u8; 128];
        for (controller, value) in cc.iter_mut().enumerate() {
            *value = set.default_cc(controller as u8);
        }
        let volume = set.cc_level(7, cc[7]);
        let expression = set.cc_level(11, cc[11]);
        let level = MultiSamplerShared::get(&shared.gain) * volume * expression;
        Self {
            rate,
            set,
            shared,
            overrides: [None; 4],
            voices: Box::new([Voice::default(); SLOTS]),
            clock: 0,
            seq: [0; 128],
            key_vel: [0; 128],
            key_on_at: [0; 128],
            keys_down: 0,
            switch,
            pedal: cc[64] >= 64,
            cc,
            initial_cc: cc,
            bend: 0.0,
            volume,
            expression,
            rng: RNG_SEED,
            smooth: smoothing(rate, 0.005),
            // A cold instrument can receive a note before rendering silence.
            level,
            frames_rendered: 0,
            sounding: false,
        }
    }

    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|v| v.active).count()
    }

    fn random(&mut self) -> f32 {
        // xorshift32: deterministic, allocation-free.
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        (self.rng >> 8) as f32 / (1u32 << 24) as f32
    }

    fn fade_out(voice: &mut Voice, rate: f32) {
        if voice.fade_step <= 0.0 {
            voice.fade_step = 1.0 / (FAST_FADE_S * rate).max(1.0);
        }
    }

    fn release_voice(voice: &mut Voice) {
        if voice.one_shot {
            return;
        }
        voice.stage = Stage::Release;
        if voice.loop_sustain {
            voice.looping = false;
        }
    }

    /// Start one zone. `amp` multiplies the zone gain (velocity, rt_decay).
    fn start_zone(&mut self, zone_index: u32, note: u8, amp: f32) {
        let set = Arc::clone(&self.set);
        let zone = &set.zones[zone_index as usize];
        let r = &zone.region;
        let sample = &set.samples[zone.sample];
        let tune_st =
            self.overrides[1].unwrap_or_else(|| MultiSamplerShared::get(&self.shared.tune_st));
        let release_scale = self.overrides[2]
            .unwrap_or_else(|| MultiSamplerShared::get(&self.shared.release_scale));

        // Choke: this zone's group silences voices that are `off_by` it.
        if r.group != 0 {
            let rate = self.rate;
            for voice in self.voices.iter_mut().filter(|v| v.active) {
                if voice.off_by == Some(r.group) && voice.group != r.group {
                    if voice.off_fast {
                        Self::fade_out(voice, rate);
                    } else {
                        voice.stage = Stage::Release;
                    }
                }
            }
        }
        // Polyphony: fade the oldest voice (releasing ones first) when full.
        let sounding = self
            .voices
            .iter()
            .filter(|v| v.active && v.fade_step <= 0.0)
            .count();
        if sounding >= set.polyphony {
            let rate = self.rate;
            if let Some(victim) = self
                .voices
                .iter_mut()
                .filter(|v| v.active && v.fade_step <= 0.0)
                .min_by_key(|v| (v.stage != Stage::Release, v.age))
            {
                Self::fade_out(victim, rate);
            }
        }
        let slot = match self.voices.iter().position(|v| !v.active) {
            Some(slot) => slot,
            None => self
                .voices
                .iter()
                .enumerate()
                .min_by(|a, b| a.1.fade.total_cmp(&b.1.fade))
                .map_or(0, |(i, _)| i),
        };

        let pitch_random = if r.pitch_random > 0.0 {
            (self.random() * 2.0 - 1.0) * r.pitch_random
        } else {
            0.0
        };
        let amp_random_db = if r.amp_random > 0.0 {
            self.random() * r.amp_random
        } else {
            0.0
        };
        let cents = (f32::from(note) - f32::from(r.pitch_keycenter)) * r.pitch_keytrack
            + (r.transpose as f32 + tune_st) * 100.0
            + r.tune
            + pitch_random;
        let base_step =
            2.0_f64.powf(f64::from(cents) / 1200.0) * f64::from(sample.rate) / f64::from(self.rate);
        let frames = sample.frames as f64;
        let end = r.end.map_or(frames, |e| (e as f64 + 1.0).min(frames));
        let (loop_start, loop_end, looping) = match r.loop_mode {
            LoopMode::NoLoop | LoopMode::OneShot => (0.0, 0.0, false),
            mode => {
                let file = sample.file_loop;
                let start = r.loop_start.or(file.map(|l| l.0));
                let end_point = r.loop_end.or(file.map(|l| l.1));
                match (start, end_point) {
                    (Some(s), Some(e)) if e > s && (e as f64) < frames => (
                        s as f64,
                        e as f64 + 1.0,
                        mode != LoopMode::Default || file.is_some(),
                    ),
                    _ => (0.0, 0.0, false),
                }
            }
        };
        let rate = self.rate;
        let secs = |s: f32| (s * rate).max(1.0);
        let release = r.release + self.cc_sum(&r.release_oncc);
        let release = (release * release_scale).max(0.002);
        self.clock += 1;
        let voice = Voice {
            active: true,
            zone: zone_index,
            note,
            held: r.trigger != Trigger::Release,
            pedal: false,
            pos: (r.offset as f64).min(end - 1.0).max(0.0),
            base_step,
            end,
            loop_start,
            loop_end,
            looping,
            loop_sustain: r.loop_mode == LoopMode::Sustain,
            one_shot: r.loop_mode == LoopMode::OneShot || r.trigger == Trigger::Release,
            gain: zone.gain_db_lin * amp * 10.0_f32.powf(-amp_random_db / 20.0),
            env: 0.0,
            stage: if r.delay > 0.0 {
                Stage::Delay
            } else {
                Stage::Attack
            },
            stage_left: secs(r.delay),
            attack_step: 1.0 / secs(r.attack),
            decay_coef: (-(1000.0_f32.ln()) / secs(r.decay)).exp(),
            sustain: r.sustain / 100.0,
            release_coef: (-(1000.0_f32.ln()) / secs(release)).exp(),
            fade: 1.0,
            fade_step: 0.0,
            age: self.clock,
            group: r.group,
            off_by: r.off_by,
            off_fast: r.off_fast,
        };
        self.voices[slot] = voice;
        self.sounding = true;
    }

    /// What the controllers add up to now.
    fn cc_sum(&self, sources: &[CcSource]) -> f32 {
        sources
            .iter()
            .map(|source| source.level(self.cc[usize::from(source.cc)]) * source.amount)
            .sum()
    }

    fn velocity_amp(&self, r: &SfzRegion, velocity: u8) -> f32 {
        let sens = self.overrides[3]
            .unwrap_or_else(|| MultiSamplerShared::get(&self.shared.velocity_sens));
        if let Some(curve) = r.velcurve_gain(velocity) {
            return 1.0 + (curve - 1.0) * sens;
        }
        let track = r.amp_veltrack + self.cc_sum(&r.amp_veltrack_oncc);
        let track = (track.clamp(-100.0, 100.0) / 100.0) * sens;
        let v = f32::from(velocity.max(1)) / 127.0;
        if track >= 0.0 {
            v.powf(2.0 * track)
        } else {
            (1.0 - v).max(1.0 / 127.0).powf(-2.0 * track)
        }
    }

    fn region_matches(&mut self, r: &SfzRegion, note: u8, velocity: u8, rand: f32) -> Option<f32> {
        let gain = r.velocity_gain(velocity)?;
        if r.seq_length > 1 && (self.seq[usize::from(note)] % r.seq_length) + 1 != r.seq_position {
            return None;
        }
        if rand < r.lorand || (r.hirand < 1.0 && rand >= r.hirand) {
            return None;
        }
        if r.sw_last.is_some() && r.sw_last != self.switch {
            return None;
        }
        if r.cc_conditions.iter().any(|&(controller, lo, hi)| {
            let value = self.cc[usize::from(controller)];
            value < lo || value > hi
        }) {
            return None;
        }
        match r.trigger {
            Trigger::First if self.keys_down > 1 => return None,
            Trigger::Legato if self.keys_down <= 1 => return None,
            _ => {}
        }
        Some(gain)
    }
}

#[inline]
fn read(sample: &ZoneSample, pos: f64) -> (f32, f32) {
    let i = pos as usize;
    let t = (pos - i as f64) as f32;
    let ch = sample.channels;
    let data = &sample.data;
    let at = |frame: usize, c: usize| -> f32 {
        data.get(frame * ch + c)
            .map_or(0.0, |v| f32::from(*v) / 32768.0)
    };
    if ch == 1 {
        let a = at(i, 0);
        let b = at(i + 1, 0);
        let v = a + (b - a) * t;
        (v, v)
    } else {
        let (al, ar) = (at(i, 0), at(i, 1));
        let (bl, br) = (at(i + 1, 0), at(i + 1, 1));
        (al + (bl - al) * t, ar + (br - ar) * t)
    }
}

impl Instrument for MultiSamplerInstrument {
    #[cfg(test)]
    fn effective_native_parameter(&self, param: usize) -> Option<f32> {
        self.overrides
            .get(param)
            .copied()
            .flatten()
            .or_else(|| self.manual_native_parameter(param))
    }
    fn set_native_automation_frame(&mut self, values: &[Option<f32>]) {
        self.overrides.fill(None);
        for (dst, value) in self.overrides.iter_mut().zip(values) {
            *dst = *value;
        }
    }
    fn manual_native_parameter(&self, param: usize) -> Option<f32> {
        let cell = match param {
            0 => &self.shared.gain,
            1 => &self.shared.tune_st,
            2 => &self.shared.release_scale,
            3 => &self.shared.velocity_sens,
            _ => return None,
        };
        Some(MultiSamplerShared::get(cell))
    }
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let gain_target = self.overrides[0]
            .unwrap_or_else(|| MultiSamplerShared::get(&self.shared.gain))
            * self.volume
            * self.expression;
        let bend = f64::from(self.bend);
        let smooth = self.smooth;
        left.fill(0.0);
        right.fill(0.0);
        if !self.sounding {
            // The first note must get the same level it would after silence.
            for _ in 0..left.len() {
                let next = self.level + (gain_target - self.level) * smooth;
                if next == self.level {
                    break;
                }
                self.level = next;
            }
            self.frames_rendered += left.len() as u64;
            self.shared.active_voices.store(0, Ordering::Relaxed);
            return;
        }
        let set = &self.set;
        for voice in self.voices.iter_mut().filter(|v| v.active) {
            let zone = &set.zones[voice.zone as usize];
            let sample = &set.samples[zone.sample];
            // CC-driven amplitude and pan are constant for the block.
            let (amp_cc, pan) = zone.cc_modulation(&self.cc);
            let range = if bend >= 0.0 {
                zone.region.bend_up
            } else {
                -zone.region.bend_down
            };
            let step = voice.base_step * 2.0_f64.powf(bend * f64::from(range) / 1200.0);
            for (out_l, out_r) in left.iter_mut().zip(right.iter_mut()) {
                match voice.stage {
                    Stage::Delay => {
                        voice.stage_left -= 1.0;
                        if voice.stage_left <= 0.0 {
                            voice.stage = Stage::Attack;
                        }
                        continue;
                    }
                    Stage::Attack => {
                        voice.env += voice.attack_step;
                        if voice.env >= 1.0 {
                            voice.env = 1.0;
                            voice.stage = Stage::Hold;
                            voice.stage_left = (zone.region.hold * self.rate).max(0.0);
                        }
                    }
                    Stage::Hold => {
                        voice.stage_left -= 1.0;
                        if voice.stage_left <= 0.0 {
                            voice.stage = if zone.region.decay > 0.0 {
                                Stage::Decay
                            } else {
                                Stage::Sustain
                            };
                            if voice.stage == Stage::Sustain {
                                voice.env = voice.sustain;
                            }
                        }
                    }
                    Stage::Decay => {
                        voice.env = voice.sustain + (voice.env - voice.sustain) * voice.decay_coef;
                        if (voice.env - voice.sustain).abs() < 1.0e-4 {
                            voice.env = voice.sustain;
                            voice.stage = Stage::Sustain;
                        }
                    }
                    Stage::Sustain => {}
                    Stage::Release => voice.env *= voice.release_coef,
                }
                let (l, r) = read(sample, voice.pos);
                let level = voice.env * voice.gain * voice.fade * amp_cc;
                *out_l += l * level * pan.0;
                *out_r += r * level * pan.1;
                voice.pos += step;
                if voice.looping && voice.pos >= voice.loop_end {
                    voice.pos -= voice.loop_end - voice.loop_start;
                }
                if voice.fade_step > 0.0 {
                    voice.fade -= voice.fade_step;
                }
                let ended = voice.pos >= voice.end - 1.0;
                let silent = voice.fade <= 0.0
                    || (voice.env < SILENT
                        && matches!(voice.stage, Stage::Release | Stage::Sustain));
                if ended || silent {
                    voice.active = false;
                    break;
                }
            }
        }
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            self.level += (gain_target - self.level) * smooth;
            *l *= self.level;
            *r *= self.level;
        }
        self.frames_rendered += left.len() as u64;
        let active = self.voices.iter().filter(|voice| voice.active).count();
        self.sounding = active != 0;
        self.shared.active_voices.store(active, Ordering::Relaxed);
    }

    fn note_on(&mut self, note: u8, velocity: u8) {
        if velocity == 0 {
            self.note_off(note);
            return;
        }
        let note = note.min(127);
        if let Some((lo, hi)) = self.set.sw_range
            && (lo..=hi).contains(&note)
        {
            self.switch = Some(note);
        }
        let key = usize::from(note);
        self.key_vel[key] = velocity;
        self.key_on_at[key] = self.clock_frames();
        self.keys_down += 1;
        // Self-masking: a key restruck while its previous note still rings
        // (pedal) releases the old note like a real damper would not, but it
        // keeps voice counts bounded.
        let rate = self.rate;
        for voice in self.voices.iter_mut() {
            if voice.active && voice.note == note && voice.pedal {
                voice.stage = Stage::Release;
                let _ = rate;
            }
        }
        let rand = self.random();
        let set = Arc::clone(&self.set);
        for &zone in &set.attack_by_key[key] {
            let region = &set.zones[zone as usize].region;
            if let Some(xfade) = self.region_matches(region, note, velocity, rand) {
                let amp = xfade * self.velocity_amp(region, velocity);
                self.start_zone(zone, note, amp);
            }
        }
        self.seq[key] = self.seq[key].wrapping_add(1);
    }

    fn note_off(&mut self, note: u8) {
        let note = note.min(127);
        let key = usize::from(note);
        if self.key_vel[key] == 0 {
            return;
        }
        self.keys_down = self.keys_down.saturating_sub(1);
        let pedal = self.pedal;
        for voice in self.voices.iter_mut() {
            if voice.active && voice.held && voice.note == note {
                voice.held = false;
                if pedal {
                    voice.pedal = true;
                } else {
                    Self::release_voice(voice);
                }
            }
        }
        // Release triggers fire when the key goes up.
        let velocity = self.key_vel[key];
        let held_s = (self.clock_frames().saturating_sub(self.key_on_at[key])) as f32 / self.rate;
        self.key_vel[key] = 0;
        let rand = self.random();
        let set = Arc::clone(&self.set);
        for &zone in &set.release_by_key[key] {
            let region = &set.zones[zone as usize].region;
            if let Some(xfade) = self.region_matches(region, note, velocity, rand) {
                let decay_db = region.rt_decay * held_s;
                let amp =
                    xfade * self.velocity_amp(region, velocity) * 10.0_f32.powf(-decay_db / 20.0);
                if amp > SILENT {
                    self.start_zone(zone, note, amp);
                }
            }
        }
    }

    fn pitch_bend(&mut self, value: u16) {
        // -1..=1; each region scales it by its own bend_up / bend_down.
        self.bend = (f32::from(value.min(16_383)) - 8192.0) / 8192.0;
    }

    fn control_change(&mut self, controller: u8, value: u8) {
        let value = value.min(127);
        let previous = std::mem::replace(&mut self.cc[usize::from(controller)], value);
        match controller {
            7 => self.volume = self.set.cc_level(7, value),
            11 => self.expression = self.set.cc_level(11, value),
            64 => {
                self.pedal_noise(previous, value);
                let down = value >= 64;
                if self.pedal && !down {
                    for voice in self.voices.iter_mut().filter(|v| v.active && v.pedal) {
                        voice.pedal = false;
                        Self::release_voice(voice);
                    }
                }
                self.pedal = down;
            }
            120 => {
                for voice in self.voices.iter_mut() {
                    voice.active = false;
                }
                self.sounding = false;
            }
            123 => self.all_notes_off(),
            _ => {}
        }
    }

    fn program_change(&mut self, _program: u8) {}

    fn all_notes_off(&mut self) {
        for voice in self.voices.iter_mut().filter(|v| v.active) {
            voice.held = false;
            voice.pedal = false;
            voice.one_shot = false;
            Self::release_voice(voice);
        }
        self.pedal = false;
        self.keys_down = 0;
        self.key_vel = [0; 128];
    }

    fn reset(&mut self) {
        for voice in self.voices.iter_mut() {
            voice.active = false;
        }
        self.sounding = false;
        self.cc = self.initial_cc;
        self.pedal = self.cc[64] >= 64;
        self.keys_down = 0;
        self.key_vel = [0; 128];
        self.key_on_at = [0; 128];
        self.bend = 0.0;
        self.volume = self.set.cc_level(7, self.cc[7]);
        self.expression = self.set.cc_level(11, self.cc[11]);
        self.switch = self.set.sw_default;
        // Round robin and random layers restart, so the same saved
        // performance renders identically after a reset.
        self.seq = [0; 128];
        self.rng = RNG_SEED;
    }

    fn reset_performance(&mut self) {
        // Stop/Seek restores the SFZ's loaded controller state (`set_ccN`
        // defaults), so a controller-gated or modulated region does not go
        // silent after `reset_controllers` returned the controllers to rest.
        // Arrangement controller chase, when the schedule owns a controller,
        // still runs afterwards and overrides this default at the playhead.
        self.cc = self.initial_cc;
        self.pedal = self.cc[64] >= 64;
        self.volume = self.set.cc_level(7, self.cc[7]);
        self.expression = self.set.cc_level(11, self.cc[11]);
        // Stop/Seek also restarts round robin and the seeded random layers;
        // the voices are already released by `all_notes_off`.
        self.seq = [0; 128];
        self.rng = RNG_SEED;
    }
}

impl MultiSamplerInstrument {
    /// Start the pedal-noise regions whose `on_locc64..=on_hicc64` range the
    /// pedal has just moved into.
    fn pedal_noise(&mut self, previous: u8, value: u8) {
        let set = Arc::clone(&self.set);
        let rand = self.random();
        for &zone in &set.pedal_zones {
            let r = &set.zones[zone as usize].region;
            let Some((lo, hi)) = r.on_cc64 else { continue };
            let inside = |v: u8| (lo..=hi).contains(&v);
            if !inside(value) || inside(previous) {
                continue;
            }
            if rand < r.lorand || (r.hirand < 1.0 && rand >= r.hirand) {
                continue;
            }
            let note = r.pitch_keycenter.min(127);
            let velocity = 100;
            let Some(xfade) = r.velocity_gain(velocity) else {
                continue;
            };
            let amp = xfade * self.velocity_amp(r, velocity);
            self.start_zone(zone, note, amp);
            if let Some(voice) = self
                .voices
                .iter_mut()
                .filter(|v| v.active && v.zone == zone)
                .max_by_key(|v| v.age)
            {
                voice.held = false;
                voice.one_shot = true;
            }
        }
    }

    /// Frames rendered so far; release triggers use it for `rt_decay`.
    fn clock_frames(&self) -> u64 {
        self.frames_rendered
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arrangement_schedule::ArrangementSchedule;
    use crate::engine::{EngineCommand, RenderEngine, create_engine};
    use crate::graph::{GraphBuilder, NodeSpec, Source};
    use crate::sequencer::ArrangementSequencer;

    fn tone(frames: usize, rate: u32, value: i16) -> ZoneSample {
        ZoneSample {
            path: PathBuf::from("t.wav"),
            data: vec![value; frames].into(),
            channels: 1,
            rate,
            frames,
            file_loop: None,
        }
    }

    /// Straight-line controller sources.
    fn sources(list: impl IntoIterator<Item = (u8, f32)>) -> Vec<CcSource> {
        list.into_iter()
            .map(|(cc, amount)| CcSource {
                cc,
                amount,
                curve: 0,
            })
            .collect()
    }

    fn region(text: &str) -> SfzRegion {
        daw_core::sfz::parse_sfz(&format!("<region> sample=t.wav {text}"), &mut |_| None)
            .unwrap()
            .regions
            .remove(0)
    }

    fn render(inst: &mut MultiSamplerInstrument, frames: usize) -> f32 {
        let mut l = vec![0.0; frames];
        let mut r = vec![0.0; frames];
        inst.render(&mut l, &mut r);
        l.iter().fold(0.0_f32, |m, v| m.max(v.abs()))
    }

    fn instrument(
        regions: Vec<(SfzRegion, usize)>,
        samples: Vec<ZoneSample>,
    ) -> MultiSamplerInstrument {
        let set = Arc::new(MultiSampleSet::from_parts("t", regions, samples));
        // Unity gain, so levels in the tests read as sample values.
        let shared = MultiSamplerShared::new(&daw_core::MultiSamplerState {
            gain: 1.0,
            ..Default::default()
        });
        MultiSamplerInstrument::new(48_000, set, shared)
    }

    fn instrument_from_sfz(
        parsed: daw_core::sfz::SfzInstrument,
        samples: Vec<ZoneSample>,
    ) -> MultiSamplerInstrument {
        let regions = parsed
            .regions
            .into_iter()
            .enumerate()
            .map(|(index, region)| (region, index))
            .collect();
        let mut set = MultiSampleSet::from_parts("t", regions, samples);
        set.set_cc = parsed.set_cc;
        let shared = MultiSamplerShared::new(&daw_core::MultiSamplerState {
            gain: 1.0,
            ..Default::default()
        });
        MultiSamplerInstrument::new(48_000, Arc::new(set), shared)
    }

    fn engine_with_sfz(
        parsed: daw_core::sfz::SfzInstrument,
        samples: Vec<ZoneSample>,
        events: Vec<(u64, EngineCommand)>,
    ) -> (crate::engine::Controller, RenderEngine) {
        let instrument = instrument_from_sfz(parsed, samples);
        let mut spec = daw_core::BuiltinInstrument::multisampler(Default::default());
        spec.uid = 42;
        let mut node = NodeSpec::midi(1);
        node.source = Source::SoundFont {
            instrument: crate::instruments::AutomatedInstrument::wrap(&spec, Box::new(instrument)),
        };
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(node)
            .add_node(NodeSpec::master(10))
            .route(1, 10, 1.0);
        let mut graph = builder.build().unwrap();
        if !events.is_empty() {
            graph.set_sequencer(ArrangementSequencer::new(&ArrangementSchedule::new(
                events,
                Vec::new(),
            )));
        }
        create_engine(graph)
    }

    fn peak(samples: &[f32]) -> f32 {
        samples
            .iter()
            .fold(0.0_f32, |maximum, sample| maximum.max(sample.abs()))
    }

    #[test]
    fn first_note_uses_saved_gain_without_silent_preroll() {
        let set = Arc::new(MultiSampleSet::from_parts(
            "cold gain control",
            vec![(region("key=60 amp_veltrack=0"), 0)],
            vec![tone(2048, 48_000, 16_384)],
        ));
        let state = daw_core::MultiSamplerState {
            gain: 0.072,
            ..Default::default()
        };
        let mut inst = MultiSamplerInstrument::new(48_000, set, MultiSamplerShared::new(&state));

        inst.note_on(60, 100);
        let first = render(&mut inst, 128);
        assert!((first - 0.036).abs() < 0.002, "first block peak {first}");
    }

    #[test]
    fn key_and_velocity_ranges_pick_zones() {
        let mut inst = instrument(
            vec![
                (region("lokey=60 hikey=60 hivel=63 amp_veltrack=0"), 0),
                (region("lokey=60 hikey=60 lovel=64 amp_veltrack=0"), 1),
            ],
            vec![tone(48_000, 48_000, 8_000), tone(48_000, 48_000, 16_000)],
        );
        inst.note_on(61, 100);
        assert_eq!(render(&mut inst, 256), 0.0, "no zone on key 61");
        inst.note_on(60, 30);
        render(&mut inst, 64);
        let soft = render(&mut inst, 256);
        inst.all_notes_off();
        inst.reset();
        inst.note_on(60, 120);
        render(&mut inst, 64);
        let loud = render(&mut inst, 256);
        assert!((soft - 8_000.0 / 32768.0).abs() < 0.01, "{soft}");
        assert!((loud - 16_000.0 / 32768.0).abs() < 0.01, "{loud}");
    }

    /// Legacy single-sample presets still load, and key/velocity bounds are
    /// inclusive at both ends of adjacent zones. A reversed range is rejected
    /// by the parser rather than silently never playing.
    #[test]
    fn multisampler_legacy_preset_and_zone_boundaries() {
        // An older saved state, written before later fields existed.
        let legacy = r#"{"sfz":{"type":"file","path":"old.sfz"},"name":"Old Piano","gain":0.5}"#;
        let state: daw_core::MultiSamplerState = serde_json::from_str(legacy).unwrap();
        assert_eq!(state.name, "Old Piano");
        assert_eq!(state.gain, 0.5);
        assert_eq!(state.tune_st, 0.0);
        assert_eq!(state.release_scale, 1.0);
        assert_eq!(state.velocity_sens, 1.0);

        // Adjacent key zones: 60 and 61, nothing outside them.
        let mut inst = instrument(
            vec![
                (region("key=60 amp_veltrack=0"), 0),
                (region("key=61 amp_veltrack=0"), 1),
            ],
            vec![tone(4_800, 48_000, 8_000), tone(4_800, 48_000, 16_000)],
        );
        let peak_at = |inst: &mut MultiSamplerInstrument, note: u8| {
            inst.reset();
            inst.note_on(note, 100);
            render(inst, 64);
            let peak = render(inst, 256) * 32_768.0;
            peak.round() as i32
        };
        assert_eq!(peak_at(&mut inst, 59), 0, "below the first zone");
        assert_eq!(peak_at(&mut inst, 60), 8_000, "first zone includes 60");
        assert_eq!(peak_at(&mut inst, 61), 16_000, "second zone includes 61");
        assert_eq!(peak_at(&mut inst, 62), 0, "above the last zone");

        // Adjacent velocity layers on one key: 1-63 and 64-127.
        let mut layers = instrument(
            vec![
                (region("key=60 lovel=1 hivel=63 amp_veltrack=0"), 0),
                (region("key=60 lovel=64 hivel=127 amp_veltrack=0"), 1),
            ],
            vec![tone(4_800, 48_000, 8_000), tone(4_800, 48_000, 16_000)],
        );
        let peak_at_velocity = |inst: &mut MultiSamplerInstrument, velocity: u8| {
            inst.reset();
            inst.note_on(60, velocity);
            render(inst, 64);
            let peak = render(inst, 256) * 32_768.0;
            peak.round() as i32
        };
        assert_eq!(peak_at_velocity(&mut layers, 1), 8_000, "lowest velocity");
        assert_eq!(
            peak_at_velocity(&mut layers, 63),
            8_000,
            "top of the soft layer"
        );
        assert_eq!(
            peak_at_velocity(&mut layers, 64),
            16_000,
            "bottom of the loud layer"
        );
        assert_eq!(
            peak_at_velocity(&mut layers, 127),
            16_000,
            "highest velocity"
        );

        // Reversed ranges are rejected with a stated reason.
        for text in [
            "<region> sample=t.wav lokey=70 hikey=60",
            "<region> sample=t.wav lovel=100 hivel=50",
        ] {
            let parsed = daw_core::sfz::parse_sfz(text, &mut |_| None).unwrap();
            assert!(
                parsed.regions.is_empty(),
                "{text}: reversed range is dropped"
            );
            assert!(
                parsed
                    .approximations
                    .iter()
                    .any(|line| line.contains("invalid zone range")),
                "{text}: the drop is reported"
            );
        }
    }

    /// One saved performance played twice renders bit-identical audio:
    /// reset restores the round-robin counters and the random seed.
    #[test]
    fn multisampler_round_robin_repeatable_export() {
        let mut inst = instrument(
            vec![
                (
                    region("key=60 seq_length=2 seq_position=1 amp_veltrack=0"),
                    0,
                ),
                (
                    region("key=60 seq_length=2 seq_position=2 amp_veltrack=0"),
                    1,
                ),
            ],
            vec![tone(4_800, 48_000, 8_000), tone(4_800, 48_000, 16_000)],
        );
        let performance = |inst: &mut MultiSamplerInstrument| {
            inst.reset();
            let mut out = Vec::new();
            // An odd number of notes leaves the round robin mid-cycle, so a
            // reset that does not restore the counter is visible.
            for velocity in [100_u8, 64, 127] {
                inst.note_on(60, velocity);
                let mut left = vec![0.0; 512];
                let mut right = vec![0.0; 512];
                inst.render(&mut left, &mut right);
                out.extend(left.iter().map(|value| value.to_bits()));
                inst.note_off(60);
            }
            out
        };
        let first = performance(&mut inst);
        let second = performance(&mut inst);
        assert_eq!(
            first, second,
            "the same saved performance renders identically"
        );
        // The first note after a reset is back on the first round-robin zone.
        inst.reset();
        inst.note_on(60, 100);
        let zone = inst.voices.iter().find(|v| v.active).map(|v| v.zone);
        assert_eq!(zone, Some(0), "reset restarts the round robin");
    }

    #[test]
    fn round_robin_alternates() {
        let mut inst = instrument(
            vec![
                (
                    region("key=60 seq_length=2 seq_position=1 amp_veltrack=0"),
                    0,
                ),
                (
                    region("key=60 seq_length=2 seq_position=2 amp_veltrack=0"),
                    1,
                ),
            ],
            vec![tone(4_800, 48_000, 8_000), tone(4_800, 48_000, 16_000)],
        );
        let mut peaks = Vec::new();
        for _ in 0..4 {
            // Clear the previous voice without resetting the round robin.
            inst.all_notes_off();
            render(&mut inst, 256);
            inst.note_on(60, 100);
            render(&mut inst, 64);
            peaks.push((render(&mut inst, 128) * 32768.0).round() as i32);
            inst.note_off(60);
        }
        assert_eq!(peaks, vec![8_000, 16_000, 8_000, 16_000]);
    }

    #[test]
    fn wav_with_long_pcm_fmt_chunk_decodes() {
        // 20-byte fmt chunk (cbSize = 2), which symphonia rejects.
        let mut wav = Vec::new();
        let samples: [i16; 4] = [0, 16_384, -16_384, 32_767];
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(4 + 28 + 8 + data.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&20_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1_u16.to_le_bytes()); // mono
        wav.extend_from_slice(&44_100_u32.to_le_bytes());
        wav.extend_from_slice(&88_200_u32.to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(&[0, 0, 0, 0]);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
        wav.extend_from_slice(&data);
        let path = std::env::temp_dir().join(format!("rusty-fmt20-{}.wav", std::process::id()));
        std::fs::write(&path, &wav).unwrap();
        let sample = decode_zone_sample(&path);
        std::fs::remove_file(&path).unwrap();
        let sample = sample.unwrap();
        assert_eq!(
            (sample.channels, sample.rate, sample.frames),
            (1, 44_100, 4)
        );
        assert_eq!(sample.data[1], 16_384);
    }

    #[test]
    fn oversized_plain_wav_is_refused_before_it_is_read() {
        // A sparse file one byte over the limit, with the 20-byte fmt chunk
        // that sends it to the plain WAV fallback.
        let mut head = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        head.extend_from_slice(&20_u32.to_le_bytes());
        head.extend_from_slice(&[1, 0, 1, 0, 0x44, 0xac, 0, 0, 0x88, 0x58, 1, 0, 2, 0, 16, 0]);
        head.extend_from_slice(&[0; 4]);
        let path = std::env::temp_dir().join(format!("rusty-huge-{}.wav", std::process::id()));
        std::fs::write(&path, &head).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(MAX_SAMPLE_FRAMES as u64 * 16 + 1024 * 1024 + 1)
            .unwrap();
        let result = decode_zone_sample(&path);
        std::fs::remove_file(&path).unwrap();
        let Err(error) = result else {
            panic!("an oversized file must not load");
        };
        assert!(error.contains("sample file too large"), "{error}");
        assert!(error.contains("rusty-huge-"), "{error}");
    }

    #[test]
    fn read_stops_at_the_limit_when_the_reported_length_is_wrong() {
        // A device or a growing file: it reports nothing and keeps coming.
        let mut source = std::io::repeat(0).take(1_000);
        assert!(matches!(
            read_capped(&mut source, 0, 10),
            Err(PlainWavError::TooLarge)
        ));
        assert_eq!(source.limit(), 1_000 - 11, "read more than limit + 1");
        let exact = read_capped(std::io::repeat(0).take(10), 0, 10);
        assert_eq!(exact.unwrap().len(), 10);
        assert!(matches!(
            read_capped(std::io::empty(), 11, 10),
            Err(PlainWavError::TooLarge)
        ));
    }

    #[test]
    fn pedal_noise_and_velocity_curve() {
        let mut inst = instrument(
            vec![
                (region("key=60 amp_velcurve_1=0.5 amp_velcurve_127=0.5"), 0),
                (region("on_locc64=64 on_hicc64=127 amp_veltrack=0"), 1),
            ],
            vec![tone(48_000, 48_000, 16_000), tone(4_800, 48_000, 16_000)],
        );
        inst.note_on(60, 127);
        let peak = render(&mut inst, 2_048);
        assert!(
            (peak - 0.5 * 16_000.0 / 32_768.0).abs() < 0.03,
            "curve sets level, got {peak}"
        );
        assert_eq!(
            inst.active_voices(),
            1,
            "pedal regions do not play from keys"
        );
        inst.control_change(64, 127);
        assert_eq!(inst.active_voices(), 2, "pedal down plays the pedal noise");
        inst.control_change(64, 100);
        assert_eq!(
            inst.active_voices(),
            2,
            "moving within the range does not retrigger"
        );
    }

    #[test]
    fn sustain_pedal_holds_and_release_triggers_fire() {
        let mut inst = instrument(
            vec![
                (region("key=60 amp_veltrack=0 ampeg_release=0.01"), 0),
                (region("key=60 trigger=release amp_veltrack=0"), 1),
            ],
            vec![tone(96_000, 48_000, 8_000), tone(4_800, 48_000, 4_000)],
        );
        inst.control_change(64, 127);
        inst.note_on(60, 100);
        render(&mut inst, 256);
        inst.note_off(60);
        assert_eq!(
            inst.active_voices(),
            2,
            "pedal holds the note and the release sample starts"
        );
        render(&mut inst, 9_600);
        assert!(
            render(&mut inst, 256) > 0.2,
            "still sounding under the pedal"
        );
        inst.control_change(64, 0);
        render(&mut inst, 4_800);
        assert_eq!(inst.active_voices(), 0);
    }

    #[test]
    fn choke_groups_cut_open_hats() {
        let mut inst = instrument(
            vec![
                (region("key=46 group=1 off_by=2 amp_veltrack=0"), 0),
                (region("key=42 group=2 amp_veltrack=0"), 0),
            ],
            vec![tone(96_000, 48_000, 8_000)],
        );
        inst.note_on(46, 100);
        render(&mut inst, 256);
        inst.note_on(42, 100);
        render(&mut inst, 1_000);
        assert_eq!(inst.active_voices(), 1, "closed hat chokes the open hat");
    }

    #[test]
    fn cc_conditions_gate_regions_by_controller() {
        let mut inst = instrument(
            vec![
                (region("key=60 locc1=0 hicc1=63 amp_veltrack=0"), 0),
                (region("key=60 locc1=64 hicc1=127 amp_veltrack=0"), 1),
            ],
            vec![tone(48_000, 48_000, 8_000), tone(48_000, 48_000, 16_000)],
        );
        let peak_at = |inst: &mut MultiSamplerInstrument, cc1: u8| {
            inst.reset();
            inst.control_change(1, cc1);
            inst.note_on(60, 100);
            render(inst, 64);
            (render(inst, 256) * 32_768.0).round() as i32
        };
        assert_eq!(peak_at(&mut inst, 0), 8_000, "soft region at low CC");
        assert_eq!(peak_at(&mut inst, 63), 8_000, "top of the soft range");
        assert_eq!(peak_at(&mut inst, 64), 16_000, "loud region from 64");
        assert_eq!(peak_at(&mut inst, 127), 16_000);
    }

    #[test]
    fn set_cc_gives_controllers_their_starting_value() {
        let parsed = daw_core::sfz::parse_sfz(
            "<control> set_cc1=100\n<region> sample=t.wav key=60 locc1=64 amp_veltrack=0",
            &mut |_| None,
        )
        .unwrap();
        assert_eq!(parsed.set_cc, vec![(1, 100)]);
        let mut set = MultiSampleSet::from_parts(
            "t",
            parsed.regions.into_iter().map(|r| (r, 0)).collect(),
            vec![tone(48_000, 48_000, 8_000)],
        );
        set.set_cc = parsed.set_cc;
        let shared = MultiSamplerShared::new(&daw_core::MultiSamplerState {
            gain: 1.0,
            ..Default::default()
        });
        let mut inst = MultiSamplerInstrument::new(48_000, Arc::new(set), shared);
        // CC1 starts at 100 from set_cc1, inside the region's [64, 127].
        inst.note_on(60, 100);
        render(&mut inst, 64);
        assert!(
            render(&mut inst, 256) > 0.1,
            "set_cc1 satisfies the condition"
        );
        inst.all_notes_off();
        inst.control_change(1, 0);
        inst.reset();
        inst.note_on(60, 100);
        render(&mut inst, 64);
        assert!(
            render(&mut inst, 256) > 0.1,
            "reset restores the set_cc1 default"
        );
    }

    #[test]
    fn amplitude_and_pan_follow_controllers() {
        let mut inst = instrument(
            vec![(
                region("key=60 amp_veltrack=0 amplitude_oncc1=100 pan_oncc10=100"),
                0,
            )],
            vec![tone(48_000, 48_000, 16_000)],
        );
        let peak = |values: &[f32]| values.iter().fold(0.0_f32, |m, v| m.max(v.abs()));
        let stereo = |inst: &mut MultiSamplerInstrument, cc1: u8, cc10: u8| {
            inst.reset();
            inst.control_change(1, cc1);
            inst.control_change(10, cc10);
            inst.note_on(60, 100);
            let mut left = vec![0.0; 512];
            let mut right = vec![0.0; 512];
            inst.render(&mut left, &mut right);
            (peak(&left), peak(&right))
        };
        let (l, r) = stereo(&mut inst, 127, 0);
        assert!(
            (l - 16_000.0 / 32_768.0).abs() < 0.02,
            "full CC1 keeps the zone at unity, got {l}"
        );
        assert!((l - r).abs() < 1.0e-6, "centred pan is equal, {l} {r}");
        let (l, _) = stereo(&mut inst, 64, 0);
        assert!(
            (l - 8_000.0 / 32_768.0).abs() < 0.02,
            "half CC1 halves the amplitude, got {l}"
        );
        let (l, r) = stereo(&mut inst, 0, 0);
        assert_eq!((l, r), (0.0, 0.0), "a controller at 0 silences the zone");
        let (l, r) = stereo(&mut inst, 127, 127);
        assert!(r > 0.4 && l < 1.0e-6, "pan_oncc pushes right: {l} {r}");
        let (l, r) = stereo(&mut inst, 127, 64);
        assert!(
            l < r && (r - 16_000.0 / 32_768.0).abs() < 0.02,
            "pan_oncc halfway right: {l} {r}"
        );
        let mut left = instrument(
            vec![(region("key=60 amp_veltrack=0 pan_oncc10=-100"), 0)],
            vec![tone(48_000, 48_000, 16_000)],
        );
        left.control_change(10, 127);
        left.note_on(60, 100);
        let mut left_out = vec![0.0; 512];
        let mut right_out = vec![0.0; 512];
        left.render(&mut left_out, &mut right_out);
        assert!(
            peak(&left_out) > 0.4 && peak(&right_out) < 1.0e-6,
            "a negative pan_oncc pushes left"
        );
    }

    #[test]
    fn amplitude_modulation_remains_finite_with_extreme_factors_and_zero() {
        let mut r = region("key=60 amp_veltrack=0");
        r.amplitude_oncc = sources([(1, f32::MAX), (2, f32::MAX), (3, 0.0)]);
        let zone = Zone::new(r, 0);
        let cc = [127; 128];
        let (amplitude, _) = zone.cc_modulation(&cc);
        assert!(
            amplitude.is_finite(),
            "extreme factors with a zero must not produce NaN: {amplitude}"
        );
        assert_eq!(amplitude, 0.0);
        let mut r = region("key=60 amp_veltrack=0");
        r.amplitude_oncc = sources([(1, f32::MAX), (2, f32::MAX)]);
        let (amplitude, _) = Zone::new(r, 0).cc_modulation(&cc);
        assert!(
            amplitude.is_finite(),
            "extreme finite inputs must not produce infinity: {amplitude}"
        );
        assert_eq!(amplitude, MAX_CC_AMPLITUDE);
        let mut r = region("key=60 amp_veltrack=0");
        r.amplitude_oncc = sources([(1, 200.0), (2, -100.0)]);
        let (amplitude, _) = Zone::new(r, 0).cc_modulation(&cc);
        assert_eq!(
            amplitude, -2.0,
            "200% and polarity inversion remain supported"
        );

        let mut r = region("key=60 amp_veltrack=0");
        r.amplitude_oncc = sources((1..=12).map(|id| (id, f32::MAX)));
        r.amplitude_oncc.extend(sources([(13, 0.0)]));
        let (amplitude, _) = Zone::new(r, 0).cc_modulation(&cc);
        assert_eq!(amplitude, 0.0, "zero stays silent even after wide overflow");

        let mut r = region("key=60 amp_veltrack=0");
        r.amplitude_oncc = sources(
            (1..=11)
                .map(|id| (id, 1.0e32))
                .chain((12..=22).map(|id| (id, 1.0e-28))),
        );
        let (amplitude, _) = Zone::new(r, 0).cc_modulation(&cc);
        assert!(
            (amplitude - 1.0).abs() < 1.0e-4,
            "large and small factors should cancel before the final limit: {amplitude}"
        );

        let mut r = region("key=60 amp_veltrack=0");
        r.amplitude_oncc = sources(
            (1..=11)
                .map(|id| (id, 1.0e-28))
                .chain((12..=22).map(|id| (id, 1.0e32))),
        );
        let (amplitude, _) = Zone::new(r, 0).cc_modulation(&cc);
        assert!(
            (amplitude - 1.0).abs() < 1.0e-4,
            "small and large factors should cancel before the final limit: {amplitude}"
        );

        let mut r = region("key=60 amp_veltrack=0");
        r.amplitude_oncc = sources([(1, f32::MAX), (2, f32::MAX)]);
        let mut inst = instrument(vec![(r, 0)], vec![tone(4_800, 48_000, 16_000)]);
        inst.control_change(1, 127);
        inst.control_change(2, 127);
        inst.note_on(60, 100);
        let mut left = [0.0; 512];
        let mut right = [0.0; 512];
        inst.render(&mut left, &mut right);
        assert!(left.iter().chain(&right).all(|sample| sample.is_finite()));
    }

    #[test]
    fn extended_and_inherited_modulation_reach_audio() {
        let parsed = daw_core::sfz::parse_sfz(
            "<global> amplitude_oncc1=100 pan_oncc10=-100\n\
             <group> amplitude_oncc1=200 pan_oncc10=200\n\
             <region> sample=t.wav key=60 amp_veltrack=0 pan=-100",
            &mut |_| None,
        )
        .unwrap();
        assert_eq!(
            parsed.regions[0].amplitude_oncc,
            sources([(1, 200.0)]),
            "the group overrides the global amplitude modulation"
        );
        assert_eq!(
            parsed.regions[0].pan_oncc,
            sources([(10, 200.0)]),
            "the group overrides the global pan modulation"
        );
        let mut inst = instrument_from_sfz(parsed, vec![tone(48_000, 48_000, 16_000)]);
        // CC1 full with 200% amplitude doubles the sample level; CC10 at
        // 64 with pan=-100 and pan_oncc10=200 lands at centre, the SFZ idiom
        // used by installed Karoryfer patches such as bear-sax and war-tuba.
        inst.control_change(1, 127);
        inst.control_change(10, 64);
        inst.note_on(60, 100);
        let mut left = vec![0.0; 512];
        let mut right = vec![0.0; 512];
        inst.render(&mut left, &mut right);
        let l = left.iter().fold(0.0_f32, |m, v| m.max(v.abs()));
        let r = right.iter().fold(0.0_f32, |m, v| m.max(v.abs()));
        let doubled = 2.0 * 16_000.0 / 32_768.0;
        assert!(
            (l - doubled).abs() < 0.05,
            "amp_oncc 200 doubles full CC, got {l} (expected {doubled})"
        );
        assert!(
            (r - doubled).abs() < 0.05,
            "pan_oncc10=200 with pan=-100 centres at CC10=64, got L {l} R {r}"
        );
        assert!(
            (l - r).abs() < 0.05,
            "extended pan modulation should centre, L {l} R {r}"
        );
    }

    #[test]
    fn transport_stop_and_seek_restore_sfz_controller_defaults() {
        let parsed = daw_core::sfz::parse_sfz(
            "<control> set_cc1=100\n\
             <region> sample=t.wav key=60 locc1=64 hicc1=127 amplitude_oncc1=100 amp_veltrack=0",
            &mut |_| None,
        )
        .unwrap();
        let (mut ui, mut engine) = engine_with_sfz(
            parsed,
            vec![tone(48_000, 48_000, 16_000)],
            vec![
                (
                    0,
                    EngineCommand::NoteOn {
                        node: 1,
                        note: 60,
                        velocity: 100,
                    },
                ),
                (150, EngineCommand::NoteOff { node: 1, note: 60 }),
                (
                    300,
                    EngineCommand::NoteOn {
                        node: 1,
                        note: 60,
                        velocity: 100,
                    },
                ),
                (48_000, EngineCommand::NoteOff { node: 1, note: 60 }),
            ],
        );
        let mut out = vec![0.0_f32; 512];
        ui.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut out, 2);
        assert!(
            peak(&out) > 0.2,
            "set_cc1=100 plays the gated and modulated region, peak {}",
            peak(&out)
        );
        ui.immediate(EngineCommand::Stop).unwrap();
        for _ in 0..3 {
            engine.process_interleaved(&mut out, 2);
        }
        assert_eq!(peak(&out), 0.0, "stopped transport is silent");
        // Play again and render past the old voice's release tail: only a
        // restored set_cc1=100 can start a new gated voice.
        ui.immediate(EngineCommand::Play).unwrap();
        for _ in 0..3 {
            engine.process_interleaved(&mut out, 2);
        }
        assert!(
            peak(&out) > 0.2,
            "Stop/Play restores set_cc1=100 instead of resetting CC1 to 0, peak {}",
            peak(&out)
        );
        ui.immediate(EngineCommand::Seek { project_frame: 500 })
            .unwrap();
        for _ in 0..3 {
            engine.process_interleaved(&mut out, 2);
        }
        assert!(
            peak(&out) > 0.2,
            "Seek restores set_cc1=100, peak {}",
            peak(&out)
        );
    }

    #[test]
    fn arrangement_controller_chase_overrides_sfz_defaults() {
        let parsed = daw_core::sfz::parse_sfz(
            "<control> set_cc1=100\n\
             <region> sample=t.wav key=60 locc1=0 hicc1=63 amp_veltrack=0\n\
             <region> sample=t.wav key=60 locc1=64 hicc1=127 amp_veltrack=0",
            &mut |_| None,
        )
        .unwrap();
        let (mut ui, mut engine) = engine_with_sfz(
            parsed,
            vec![tone(48_000, 48_000, 8_000), tone(48_000, 48_000, 16_000)],
            vec![
                (
                    0,
                    EngineCommand::NoteOn {
                        node: 1,
                        note: 60,
                        velocity: 100,
                    },
                ),
                (
                    200,
                    EngineCommand::ControlChange {
                        node: 1,
                        channel: 0,
                        controller: 1,
                        value: 127,
                    },
                ),
                (48_000, EngineCommand::NoteOff { node: 1, note: 60 }),
            ],
        );
        let mut out = vec![0.0_f32; 512];
        // The schedule owns CC1, so chase at the start uses the controller's
        // rest value (0) and selects the soft layer even though the SFZ
        // default is set_cc1=100.
        ui.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut out, 2);
        assert!(
            (peak(&out) - 8_000.0 / 32_768.0).abs() < 0.03,
            "chase rest CC1=0 picks the soft layer, peak {}",
            peak(&out)
        );
        // Seeking after the arrangement's CC1=127 event chases 127, which
        // overrides the SFZ default and picks the loud layer. Render two
        // blocks so the replaced voice's release tail is gone before measuring.
        ui.immediate(EngineCommand::Seek { project_frame: 500 })
            .unwrap();
        for _ in 0..2 {
            engine.process_interleaved(&mut out, 2);
        }
        assert!(
            (peak(&out) - 16_000.0 / 32_768.0).abs() < 0.03,
            "chase after CC1=127 picks the loud layer, peak {}",
            peak(&out)
        );
        // Seeking before the first CC1 event chases rest 0 again.
        ui.immediate(EngineCommand::Seek { project_frame: 100 })
            .unwrap();
        for _ in 0..2 {
            engine.process_interleaved(&mut out, 2);
        }
        assert!(
            (peak(&out) - 8_000.0 / 32_768.0).abs() < 0.03,
            "seek before the event chases rest CC1=0, peak {}",
            peak(&out)
        );
    }

    #[test]
    fn pitch_follows_key_and_sample_rate() {
        let mut inst = instrument(
            vec![(region("lokey=0 hikey=127 pitch_keycenter=60"), 0)],
            vec![tone(1_000, 24_000, 1)],
        );
        inst.note_on(72, 100);
        let voice = inst.voices.iter().find(|v| v.active).unwrap();
        assert!(
            (voice.base_step - 1.0).abs() < 1.0e-9,
            "octave up at half the rate = 1.0, got {}",
            voice.base_step
        );
    }

    #[test]
    fn curves_release_and_velocity_follow_controllers() {
        let parsed = |text: &str| {
            daw_core::sfz::parse_sfz(&format!("<region> sample=t.wav key=60 {text}"), &mut |_| {
                None
            })
            .unwrap()
        };
        let sample = || vec![tone(48_000, 48_000, 16_000)];
        let stereo = |inst: &mut MultiSamplerInstrument| {
            let (mut left, mut right) = (vec![0.0; 512], vec![0.0; 512]);
            inst.render(&mut left, &mut right);
            (peak(&left), peak(&right))
        };
        // The Headroom Piano idiom: a centred controller must stay centred.
        let mut inst = instrument_from_sfz(
            parsed("amp_veltrack=0 set_hdcc75=0.5 pan_oncc75=100 pan_curvecc75=1"),
            sample(),
        );
        inst.note_on(60, 100);
        let (l, r) = stereo(&mut inst);
        assert!((l - r).abs() < 0.02 && l > 0.4, "centre: {l} {r}");
        inst.control_change(75, 0);
        let (l, r) = stereo(&mut inst);
        assert!(l > 0.4 && r < 1.0e-6, "bipolar curve at 0 is left: {l} {r}");

        // Release: 0.5 s from the controller instead of a click.
        for (text, rings) in [
            ("ampeg_release=0", false),
            ("ampeg_release=0 ampeg_release_oncc72=1 set_cc72=64", true),
            (
                "ampeg_release=1 ampeg_release_oncc72=-9 set_cc72=127",
                false,
            ),
        ] {
            let mut inst = instrument_from_sfz(parsed(text), sample());
            inst.note_on(60, 100);
            render(&mut inst, 512);
            inst.note_off(60);
            render(&mut inst, 1_024);
            assert_eq!(render(&mut inst, 64) > 0.05, rings, "{text}");
        }

        // Velocity: the controller turns tracking on.
        let soft = |text: &str| {
            let mut inst = instrument_from_sfz(parsed(text), sample());
            inst.note_on(60, 32);
            render(&mut inst, 512)
        };
        let full = 16_000.0 / 32_768.0;
        let flat = soft("amp_veltrack=0 amp_veltrack_oncc73=100");
        assert!((flat - full).abs() < 0.02, "{flat}");
        let tracked = soft("amp_veltrack=0 amp_veltrack_oncc73=100 set_cc73=127");
        assert!(
            (tracked - soft("")).abs() < 1.0e-4 && tracked < 0.1,
            "{tracked}"
        );
    }

    #[test]
    fn a_volume_curve_in_the_file_replaces_the_built_in_one() {
        let level = |text: &str, moved: Option<u8>| {
            let parsed = daw_core::sfz::parse_sfz(
                &format!("<region> sample=t.wav key=60 amp_veltrack=0 {text}"),
                &mut |_| None,
            )
            .unwrap();
            let mut inst = instrument_from_sfz(parsed, vec![tone(48_000, 48_000, 16_000)]);
            if let Some(value) = moved {
                inst.control_change(7, value);
                inst.reset();
                inst.control_change(7, value);
            }
            inst.note_on(60, 100);
            render(&mut inst, 4_096);
            render(&mut inst, 64) / (16_000.0 / 32_768.0)
        };
        let x = 100.0_f32 / 127.0;
        let near = |got: f32, want: f32| assert!((got - want).abs() < 0.01, "{got} {want}");
        near(level("set_cc7=100", None), x * x);
        // The saxophones' and pianos' idiom: once, not twice.
        let own = "amplitude_oncc7=100 amplitude_curvecc7=4";
        near(level(&format!("set_cc7=100 {own}"), None), x * x);
        near(level(own, Some(100)), x * x);
        near(level(&own.replace('7', "11"), Some(100)), x * x);
        // Without a curve the level stays what saved projects have.
        near(level("set_cc7=100 amplitude_oncc7=100", None), x * x * x);
    }
}
