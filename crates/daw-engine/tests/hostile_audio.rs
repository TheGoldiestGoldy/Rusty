// SPDX-License-Identifier: GPL-3.0-or-later
//! Audio files and their caches may be truncated, lie about their lengths or
//! be made to crash Rusty. Every reader must return an error or finite audio,
//! without panicking and without reserving absurd amounts of memory. The
//! damage is seeded, so a failure prints the case that repeats it.
use daw_core::MultiSamplerState;
use daw_core::preview::Sha256;
use daw_engine::audio_file::{AudioLoadError, decode_to_chunks};
use daw_engine::media::{AudioAsset, MediaLoader, Peak, StreamedAsset};
use daw_engine::multisample::{LoadProgress, decode_zone_sample};
use daw_engine::spatial::{IrSource, PreparedIr};
use daw_engine::{
    Instrument, MultiSamplerInstrument, MultiSamplerShared, Source, StereoFrame, decode_to_source,
    load_multisample,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "../../daw-core/tests/support/hostile.rs"]
mod hostile;
use hostile::{Rng, damage_bytes, survive_every};

/// The most one request may ask for while a tiny file is read.
const LARGEST_REQUEST: usize = 64 * 1024 * 1024;

thread_local! {
    static LARGEST: Cell<usize> = const { Cell::new(0) };
}

/// Remembers the largest request each thread made.
struct Measured;

impl Measured {
    fn note(size: usize) -> bool {
        let _ = LARGEST.try_with(|largest| largest.set(largest.get().max(size)));
        // Fail here rather than fill the computer's memory.
        size <= 1 << 30
    }
}

// SAFETY: every request goes to the system allocator unchanged, or is refused
// with null, which the allocator contract allows.
unsafe impl GlobalAlloc for Measured {
    // SAFETY: the caller's layout is passed on as it is.
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !Self::note(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: see the implementation.
        unsafe { System.alloc(layout) }
    }
    // SAFETY: the caller's layout is passed on as it is.
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !Self::note(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: see the implementation.
        unsafe { System.alloc_zeroed(layout) }
    }
    // SAFETY: the pointer came from the system allocator above.
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if !Self::note(size) {
            return std::ptr::null_mut();
        }
        // SAFETY: see the implementation.
        unsafe { System.realloc(pointer, layout, size) }
    }
    // SAFETY: the pointer came from the system allocator above.
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: see the implementation.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Measured = Measured;

fn bounded<T>(read: impl FnOnce() -> T) -> T {
    LARGEST.set(0);
    let result = read();
    let largest = LARGEST.get();
    assert!(largest <= LARGEST_REQUEST, "asked for {largest} bytes");
    result
}

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "rusty-hostile-audio-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn chunk(out: &mut Vec<u8>, id: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
    if body.len() % 2 == 1 {
        out.push(0);
    }
}

/// A WAV with a sampler loop. `tag` 1 is integer PCM, 3 is float.
fn wav(tag: u16, channels: u16, rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
    let block = channels * (bits / 8);
    let mut fmt = Vec::new();
    for field in [tag, channels] {
        fmt.extend_from_slice(&field.to_le_bytes());
    }
    fmt.extend_from_slice(&rate.to_le_bytes());
    fmt.extend_from_slice(&rate.wrapping_mul(u32::from(block)).to_le_bytes());
    for field in [block, bits] {
        fmt.extend_from_slice(&field.to_le_bytes());
    }
    let mut smpl = vec![0_u8; 60];
    smpl[28..32].copy_from_slice(&1_u32.to_le_bytes());
    smpl[44..48].copy_from_slice(&10_u32.to_le_bytes());
    smpl[48..52].copy_from_slice(&90_u32.to_le_bytes());
    let mut body = b"WAVE".to_vec();
    chunk(&mut body, b"fmt ", &fmt);
    chunk(&mut body, b"smpl", &smpl);
    chunk(&mut body, b"data", data);
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend(body);
    out
}

fn pcm16(rate: u32, frames: usize) -> Vec<u8> {
    let data: Vec<u8> = (0..frames * 2)
        .flat_map(|i| ((i * 397) as i16).to_le_bytes())
        .collect();
    wav(1, 2, rate, 16, &data)
}

fn float32(rate: u32, samples: &[f32]) -> Vec<u8> {
    let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    wav(3, 2, rate, 32, &data)
}

/// One valid file of each kind the loaders are given.
fn files() -> Vec<(&'static str, Vec<u8>)> {
    let tone: Vec<f32> = (0..400).map(|i| (i as f32 * 0.05).sin()).collect();
    let eight: Vec<u8> = (0..400).map(|i| (i % 255) as u8).collect();
    let wide: Vec<u8> = (0..600).map(|i| (i % 251) as u8).collect();
    vec![
        ("pcm16.wav", pcm16(44_100, 400)),
        ("float.wav", float32(48_000, &tone)),
        ("pcm8.wav", wav(1, 1, 22_050, 8, &eight)),
        ("pcm24.wav", wav(1, 2, 96_000, 24, &wide)),
        ("tone.aif", include_bytes!("fixtures/audio/tone.aif").into()),
        (
            "tone.flac",
            include_bytes!("fixtures/audio/tone.flac").into(),
        ),
        ("tone.mp3", include_bytes!("fixtures/audio/tone.mp3").into()),
        ("tone.ogg", include_bytes!("fixtures/audio/tone.ogg").into()),
        ("tone.m4a", include_bytes!("fixtures/audio/tone.m4a").into()),
        ("tone.caf", include_bytes!("fixtures/audio/tone.caf").into()),
        ("tone.mkv", include_bytes!("fixtures/audio/tone.mkv").into()),
        ("tone.mov", include_bytes!("fixtures/audio/tone.mov").into()),
        // These two carry a title and a picture.
        (
            "tagged.flac",
            include_bytes!("fixtures/audio/tagged.flac").into(),
        ),
        (
            "tagged.mp3",
            include_bytes!("fixtures/audio/tagged.mp3").into(),
        ),
    ]
}

/// How far into a file [`lie`] writes. An M4A keeps its tables, and a tagged
/// file its texts, behind the header.
fn reach(name: &str) -> usize {
    match name {
        "tone.m4a" | "tone.mkv" | "tone.mov" | "tagged.flac" | "tagged.mp3" => 1_024,
        _ => 96,
    }
}

/// Damage anywhere, or a lie in the first `reach` bytes: a zero, huge or
/// negative length, channel count or sample rate, in either byte order.
fn lie(bytes: &mut Vec<u8>, reach: usize, rng: &mut Rng) {
    if rng.below(2) == 0 {
        damage_bytes(bytes, rng);
        return;
    }
    let lies = [
        0,
        1,
        3,
        0xFF,
        0xFFFF,
        0x0001_0000,
        0x7FFF_FFFF,
        0x8000_0000,
        0xFFFF_FFFF,
        4_294_967_291,
    ];
    for _ in 0..=rng.below(3) {
        let width = [2, 4][rng.below(2)];
        if bytes.len() <= width {
            return;
        }
        let at = rng.below(bytes.len().min(reach) - width);
        let value: u32 = lies[rng.below(lies.len())];
        let little = value.to_le_bytes();
        let big = value.to_be_bytes();
        let field = if rng.below(2) == 0 {
            &little[..width]
        } else {
            &big[4 - width..]
        };
        bytes[at..at + width].copy_from_slice(field);
    }
}

fn finite(frames: &[StereoFrame]) -> bool {
    frames
        .iter()
        .all(|f| f.left.is_finite() && f.right.is_finite())
}

fn resident(path: &Path, rate: u32) -> Result<Arc<[StereoFrame]>, AudioLoadError> {
    decode_to_source(path, rate, 0).map(|source| {
        let Source::Samples { frames, .. } = source else {
            panic!("a file decodes to samples");
        };
        frames
    })
}

fn chunked(path: &Path, rate: u32) -> Result<u64, AudioLoadError> {
    let mut total = 0_u64;
    // The decoder turns a panic in the consumer into an error, so record what
    // it saw and assert once it has returned.
    let mut all_finite = true;
    let decoded = decode_to_chunks(path, rate, |frames| {
        all_finite &= finite(frames);
        total += frames.len() as u64;
        // A lying file must not run for ever.
        if total > 4_000_000 {
            return Err(AudioLoadError::TooLong);
        }
        Ok(())
    });
    assert!(all_finite, "non-finite chunk");
    let length = decoded?;
    assert_eq!(length, total);
    Ok(total)
}

#[test]
fn every_kind_of_audio_file_loads_while_it_is_whole() {
    let folder = Folder::new();
    for (name, bytes) in files() {
        let path = folder.file(name, &bytes);
        let frames = bounded(|| resident(&path, 48_000)).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(!frames.is_empty() && finite(&frames), "{name}");
        bounded(|| chunked(&path, 48_000)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let zone = bounded(|| decode_zone_sample(&path)).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(zone.data.len(), zone.frames * zone.channels, "{name}");
    }
}

#[test]
fn damaged_audio_files_are_refused_or_finite() {
    let folder = Folder::new();
    for (name, valid) in files() {
        survive_every(
            20,
            name,
            |rng| {
                let mut bytes = valid.clone();
                lie(&mut bytes, reach(name), rng);
                bytes
            },
            |bytes| {
                let path = folder.file(name, bytes);
                if let Ok(frames) = bounded(|| resident(&path, 48_000)) {
                    assert!(finite(&frames), "non-finite audio");
                }
                let _ = bounded(|| chunked(&path, 44_100));
                if let Ok(zone) = bounded(|| decode_zone_sample(&path)) {
                    assert!((1..=2).contains(&zone.channels));
                    assert_eq!(zone.data.len(), zone.frames * zone.channels);
                }
                if name.ends_with(".wav")
                    && let Ok(ir) =
                        bounded(|| PreparedIr::load(IrSource::Wav(&path), 48_000, 1.0, 1.0))
                {
                    assert!(!ir.is_empty());
                }
            },
        );
    }
}

#[test]
fn float_wav_with_nan_and_infinity_decodes_to_finite_audio() {
    let folder = Folder::new();
    for rate in [48_000, 44_100] {
        let mut samples = vec![0.25_f32; 512];
        samples[100] = f32::NAN;
        samples[201] = f32::INFINITY;
        samples[302] = f32::NEG_INFINITY;
        samples[403] = f32::MAX;
        samples[405] = f32::MAX;
        let path = folder.file("nan.wav", &float32(rate, &samples));
        assert!(finite(&resident(&path, 48_000).unwrap()), "{rate} Hz");
        chunked(&path, 48_000).unwrap();
    }
}

/// Symphonia counts AIFF's sound-chunk header as audio, which made the
/// streaming decoder refuse every AIFF as truncated.
#[test]
fn a_whole_aiff_of_any_sample_size_loads_through_the_streaming_decoder() {
    let folder = Folder::new();
    for (channels, bits) in [(1_u16, 8_u16), (2, 16), (2, 24), (1, 16), (2, 32)] {
        let frames = 500_u32;
        let data = vec![0_u8; frames as usize * usize::from(channels * bits / 8)];
        let mut body = b"AIFFCOMM".to_vec();
        body.extend_from_slice(&18_u32.to_be_bytes());
        body.extend_from_slice(&channels.to_be_bytes());
        body.extend_from_slice(&frames.to_be_bytes());
        body.extend_from_slice(&bits.to_be_bytes());
        // 48,000 as an 80-bit float.
        body.extend_from_slice(&[0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]);
        body.extend_from_slice(b"SSND");
        body.extend_from_slice(&(data.len() as u32 + 8).to_be_bytes());
        body.extend_from_slice(&[0; 8]);
        body.extend_from_slice(&data);
        let mut file = b"FORM".to_vec();
        file.extend_from_slice(&(body.len() as u32).to_be_bytes());
        file.extend(&body);
        let path = folder.file("whole.aif", &file);
        let found = chunked(&path, 48_000);
        assert!(
            matches!(found, Ok(500)),
            "{channels} x {bits} bit: {found:?}"
        );
        // Cut short, it is still refused.
        let path = folder.file("short.aif", &file[..file.len() - 100]);
        assert!(chunked(&path, 48_000).is_err(), "{channels} x {bits} bit");
    }
}

/// Symphonia panics on a sample rate of zero.
#[test]
fn an_aiff_claiming_no_sample_rate_is_an_error_not_a_panic() {
    let folder = Folder::new();
    let mut file = include_bytes!("fixtures/audio/tone.aif").to_vec();
    let comm = file.windows(4).position(|w| w == b"COMM").unwrap();
    file[comm + 16..comm + 26].fill(0);
    let path = folder.file("zero.aif", &file);
    assert!(resident(&path, 48_000).is_err());
    assert!(chunked(&path, 48_000).is_err());
    assert!(decode_zone_sample(&path).is_err());
}

/// A sample rate of 1 Hz once asked the resampler for gigabytes.
#[test]
fn a_tiny_wav_with_an_absurd_sample_rate_is_refused_cheaply() {
    let folder = Folder::new();
    for rate in [1, 7, 4_294_967_291] {
        let path = folder.file("rate.wav", &pcm16(rate, 400));
        let loaded = bounded(|| resident(&path, 48_000));
        assert!(
            matches!(loaded, Err(AudioLoadError::InvalidSampleRate)),
            "{rate} Hz: {loaded:?}"
        );
        assert!(bounded(|| chunked(&path, 48_000)).is_err(), "{rate} Hz");
    }
}

/// `bytes` with the four at `at` overwritten.
fn with_lie(bytes: &[u8], at: usize, lie: [u8; 4]) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    bytes[at..at + 4].copy_from_slice(&lie);
    bytes
}

/// Symphonia reserved what a file claimed before it read on. One damaged count
/// in an M4A asked for 64 GB, which ends the program and any unsaved work.
#[test]
fn a_length_the_file_cannot_back_is_refused_cheaply() {
    const LIE: u32 = 0xFFFF_FFF0;
    let at = |bytes: &[u8], text: &[u8]| {
        let found = bytes.windows(text.len()).position(|w| w == text);
        found.unwrap_or_else(|| panic!("no {}", String::from_utf8_lossy(text)))
    };
    let mut lies = Vec::new();

    // The tables of an M4A: their name, version and flags, then the count.
    let m4a = include_bytes!("fixtures/audio/tone.m4a");
    for (table, count) in [(b"stts", 8), (b"stsc", 8), (b"stco", 8), (b"stsz", 12)] {
        let bytes = with_lie(m4a, at(m4a, table) + count, LIE.to_be_bytes());
        lies.push(("lie.m4a", bytes));
    }
    let mut wide = with_lie(m4a, at(m4a, b"stco") + 8, LIE.to_be_bytes());
    let table = at(&wide, b"stco");
    wide[table..table + 4].copy_from_slice(b"co64");
    lies.push(("wide.m4a", wide));

    // How many frames a packet of uncompressed audio in a MOV holds.
    let mov = include_bytes!("fixtures/audio/tone.mov");
    let frames = at(mov, b"lpcm") + 64;
    lies.push(("frames.mov", with_lie(mov, frames, LIE.to_be_bytes())));

    // A comment's length, and a picture's: its type, its data.
    let flac = include_bytes!("fixtures/audio/tagged.flac");
    let picture = at(flac, b"image/png");
    lies.push((
        "comment.flac",
        with_lie(flac, at(flac, b"title=Tone") - 4, LIE.to_le_bytes()),
    ));
    lies.push(("type.flac", with_lie(flac, picture - 4, LIE.to_be_bytes())));
    lies.push(("text.flac", with_lie(flac, picture + 9, LIE.to_be_bytes())));
    lies.push(("data.flac", with_lie(flac, picture + 29, LIE.to_be_bytes())));

    // A packet table in a CAF, ahead of its audio.
    let caf = include_bytes!("fixtures/audio/tone.caf");
    let mut packets = b"pakt".to_vec();
    packets.extend_from_slice(&24_u64.to_be_bytes());
    packets.extend_from_slice(&(1_u64 << 40).to_be_bytes());
    packets.extend_from_slice(&[0; 16]);
    let mut bytes = caf.to_vec();
    let data = at(caf, b"data");
    bytes.splice(data..data, packets);
    lies.push(("packets.caf", bytes));

    // A CAF with one packet of MP3, which the table says is 2^40 bytes long.
    let mut packet = b"caff\0\x01\0\0desc".to_vec();
    packet.extend_from_slice(&32_u64.to_be_bytes());
    packet.extend_from_slice(&48_000_f64.to_be_bytes());
    packet.extend_from_slice(b".mp3");
    // No flags, packets of any size with 1,152 frames, mono, compressed.
    for field in [0_u32, 0, 1_152, 1, 0] {
        packet.extend_from_slice(&field.to_be_bytes());
    }
    packet.extend_from_slice(b"pakt");
    for field in [30_u64, 1, 1_152, 0] {
        packet.extend_from_slice(&field.to_be_bytes());
    }
    packet.extend_from_slice(&[0xA0, 0x80, 0x80, 0x80, 0x80, 0]);
    packet.extend_from_slice(b"data");
    packet.extend_from_slice(&68_u64.to_be_bytes());
    packet.extend_from_slice(&[0; 68]);
    lies.push(("packet.caf", packet));

    // A text in a WAV. The chunks around it claim to be a little longer, or
    // Symphonia would refuse it for that.
    let mut wav = b"RIFF\xFF\xFF\xFF\xFFWAVEfmt \x10\0\0\0".to_vec();
    wav.extend_from_slice(&[1, 0, 2, 0, 0x80, 0xBB, 0, 0, 0, 0xEE, 2, 0, 4, 0, 16, 0]);
    wav.extend_from_slice(b"LIST\0\xFF\xFF\xFFINFOINAM\0\xFE\xFF\xFFTone");
    lies.push(("text.wav", wav));

    let folder = Folder::new();
    for (name, bytes) in lies {
        let path = folder.file(name, &bytes);
        assert!(bounded(|| resident(&path, 48_000)).is_err(), "{name}");
        assert!(bounded(|| chunked(&path, 48_000)).is_err(), "{name}");
        assert!(bounded(|| decode_zone_sample(&path)).is_err(), "{name}");
    }
}

/// Symphonia went round for ever when the FLAC settings in an MKV did not
/// start with the block it looked for. The test then never ends.
#[test]
fn an_mkv_without_its_flac_settings_is_refused() {
    let mkv = include_bytes!("fixtures/audio/tone.mkv");
    let marker = mkv.windows(4).position(|w| w == b"fLaC").unwrap();
    // An empty block of padding, and more to follow.
    let bytes = with_lie(mkv, marker + 4, [1, 0, 0, 0]);
    let folder = Folder::new();
    let path = folder.file("padding.mkv", &bytes);
    assert!(resident(&path, 48_000).is_err());
}

/// The settings a file hands to its decoder also decide how much it reserves.
#[test]
fn damaged_decoder_settings_are_refused_cheaply() {
    use symphonia::core::codecs::{
        CODEC_TYPE_ALAC, CODEC_TYPE_VORBIS, CodecParameters, DecoderOptions,
    };
    // ALAC: a frame of four thousand million samples.
    let mut alac = vec![0xFF, 0xFF, 0xFF, 0xF0, 0, 16, 40, 10, 14, 2, 0, 255];
    alac.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xBB, 0x80]);

    // Vorbis: one codebook, described in a few bits. All of its entries are
    // `length` bits long, and one value stands for everything.
    let vorbis = |dimensions: u128, entries: u128, length: u128| {
        let mut settings = b"\x01vorbis\0\0\0\0\x02\x80\xBB\0\0".to_vec();
        settings.extend_from_slice(&[0; 12]);
        settings.extend_from_slice(b"\xB8\x01\x05vorbis\0");
        let count_width = 128 - entries.leading_zeros();
        let (mut bits, mut used) = (0_u128, 0);
        for (value, width) in [
            (0x56_4342, 24),
            (dimensions, 16),
            (entries, 24),
            (1, 1),
            (length - 1, 5),
            (entries, count_width),
            (1, 4),
        ] {
            bits |= value << used;
            used += width;
        }
        settings.extend_from_slice(&bits.to_le_bytes());
        settings.extend_from_slice(&[0; 64]);
        settings
    };

    for (codec, settings) in [
        (CODEC_TYPE_ALAC, alac),
        // 2 GB in the smaller dimensions a decoder may meet, then too many.
        (CODEC_TYPE_VORBIS, vorbis(31, 0xFF_FFFF, 24)),
        (CODEC_TYPE_VORBIS, vorbis(33, 2, 1)),
    ] {
        let mut params = CodecParameters::new();
        params
            .for_codec(codec)
            .with_sample_rate(48_000)
            .with_extra_data(settings.into());
        let decoder = bounded(|| {
            symphonia::default::get_codecs()
                .make(&params, &DecoderOptions::default())
                .err()
        });
        let error = decoder.expect("nonsense was accepted").to_string();
        assert!(error.contains("too large"), "{error}");
    }
}

/// The room size sets the rate an impulse response is converted to, so it can
/// share no factor with the rate of the file.
#[test]
fn a_custom_impulse_response_loads_at_any_project_rate_and_size() {
    let folder = Folder::new();
    let path = folder.file("ir.wav", &pcm16(48_000, 4_800));
    // 192,000 Hz at size 1.500005 converts to 288,001 Hz.
    let ir = PreparedIr::load(IrSource::Wav(&path), 192_000, 1.500_005, 1.0)
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(ir.len(), 28_801);
}

#[test]
fn an_instrument_with_damaged_samples_plays_finite_audio() {
    let folder = Folder::new();
    let sfz = folder.file(
        "test.sfz",
        b"<region> sample=a.wav lokey=0 hikey=127 pitch_keycenter=60 loop_mode=loop_continuous",
    );
    let tone: Vec<f32> = (0..400).map(|i| (i as f32 * 0.1).sin()).collect();
    let bases = [pcm16(44_100, 200), float32(48_000, &tone)];
    survive_every(
        20,
        "instrument",
        |rng| {
            let mut bytes = bases[rng.below(bases.len())].clone();
            lie(&mut bytes, 96, rng);
            bytes
        },
        |bytes| {
            folder.file("a.wav", bytes);
            let Ok(set) = load_multisample(&sfz, Some(&folder.0), &LoadProgress::default()) else {
                return;
            };
            let handle = MultiSamplerShared::new(&MultiSamplerState::default());
            let mut instrument = MultiSamplerInstrument::new(48_000, Arc::new(set), handle);
            instrument.note_on(96, 127);
            instrument.note_on(24, 1);
            let (mut left, mut right) = ([0.0; 512], [0.0; 512]);
            instrument.render(&mut left, &mut right);
            assert!(left.iter().chain(&right).all(|sample| sample.is_finite()));
        },
    );
}

const CACHE_FILES: [&str; 4] = ["meta", "f32", "blocks", "peaks"];

fn cache_file(cache: &Path, extension: &str) -> PathBuf {
    fs::read_dir(cache)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == extension))
        .unwrap()
}

fn streamed(cache: &Path, source: &Path) -> Arc<AudioAsset> {
    MediaLoader::new(cache.to_owned(), true)
        .with_resident_threshold(0)
        .load(source, 48_000)
        .unwrap()
}

fn contents(asset: &StreamedAsset) -> (Arc<[StereoFrame]>, Vec<Vec<Peak>>) {
    let peaks = (0..asset.peaks().level_count())
        .map(|level| {
            let count = asset.peaks().peak_count(level).unwrap() as usize;
            let mut out = vec![Peak::default(); count];
            assert_eq!(asset.peaks().read(level, 0, &mut out).unwrap(), count);
            out
        })
        .collect();
    (asset.read_resident_frames().unwrap(), peaks)
}

/// Rewrite the digests in the manifest, so a forged payload gets past them.
fn reseal(cache: &Path) {
    let manifest = cache_file(cache, "meta");
    let mut bytes = fs::read(&manifest).unwrap();
    for (at, extension) in [(48, "blocks"), (80, "peaks")] {
        let mut hash = Sha256::new();
        hash.update(&fs::read(cache_file(cache, extension)).unwrap());
        if bytes.len() >= at + 32 {
            bytes[at..at + 32].copy_from_slice(&hash.finish());
        }
    }
    fs::write(manifest, bytes).unwrap();
}

#[test]
fn damaged_cache_files_are_rebuilt_from_the_source() {
    let folder = Folder::new();
    let source = folder.file("source.wav", &pcm16(48_000, 3_000));
    let cache = folder.0.join("cache");
    let first = streamed(&cache, &source);
    let AudioAsset::Streamed(asset) = first.as_ref() else {
        panic!("expected a streamed asset");
    };
    let (frames, peaks) = contents(asset);
    drop(first);
    let whole: Vec<Vec<u8>> = CACHE_FILES
        .map(|extension| fs::read(cache_file(&cache, extension)).unwrap())
        .into();
    survive_every(
        20,
        "media cache",
        |rng| {
            let which = rng.below(CACHE_FILES.len());
            let mut bytes = whole[which].clone();
            lie_or_cut(&mut bytes, rng);
            bytes.insert(0, which as u8);
            bytes
        },
        |input| {
            for (extension, bytes) in CACHE_FILES.iter().zip(&whole) {
                fs::write(cache_file(&cache, extension), bytes).unwrap();
            }
            let extension = CACHE_FILES[usize::from(input[0])];
            fs::write(cache_file(&cache, extension), &input[1..]).unwrap();
            let rebuilt = bounded(|| streamed(&cache, &source));
            let AudioAsset::Streamed(asset) = rebuilt.as_ref() else {
                panic!("expected a streamed asset");
            };
            let (found, found_peaks) = contents(asset);
            assert!(found.len() == frames.len() && finite(&found));
            assert!(
                found
                    .iter()
                    .zip(frames.iter())
                    .all(|(a, b)| a.left.to_bits() == b.left.to_bits()
                        && a.right.to_bits() == b.right.to_bits())
            );
            assert_eq!(found_peaks, peaks);
        },
    );

    // A cache that was forged, digests and all, still must not be trusted
    // past its own checks.
    survive_every(
        20,
        "forged cache",
        |rng| {
            let which = [0, 3][rng.below(2)];
            let mut bytes = whole[which].clone();
            lie_or_cut(&mut bytes, rng);
            bytes.insert(0, which as u8);
            bytes
        },
        |input| {
            for (extension, bytes) in CACHE_FILES.iter().zip(&whole) {
                fs::write(cache_file(&cache, extension), bytes).unwrap();
            }
            let extension = CACHE_FILES[usize::from(input[0])];
            fs::write(cache_file(&cache, extension), &input[1..]).unwrap();
            reseal(&cache);
            let loaded = bounded(|| streamed(&cache, &source));
            let AudioAsset::Streamed(asset) = loaded.as_ref() else {
                return;
            };
            for level in 0..asset.peaks().level_count() {
                let mut out = [Peak::default(); 64];
                if let Ok(count) = asset.peaks().read(level, 0, &mut out) {
                    assert!(out[..count].iter().all(|p| {
                        [p.left_min, p.left_max, p.right_min, p.right_max]
                            .iter()
                            .all(|v| v.is_finite())
                    }));
                }
            }
        },
    );
}

/// Rusty once wrote what a float file held into its cache, so a cache made
/// then can hold not-a-number under digests that are all correct.
#[test]
fn an_older_cache_holding_non_finite_audio_reads_as_finite() {
    let folder = Folder::new();
    let source = folder.file("source.wav", &pcm16(48_000, 3_000));
    let cache = folder.0.join("cache");
    drop(streamed(&cache, &source));
    let payload = cache_file(&cache, "f32");
    let mut bytes = fs::read(&payload).unwrap();
    for (frame, value) in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY]
        .into_iter()
        .enumerate()
    {
        bytes[frame * 8..][..4].copy_from_slice(&value.to_le_bytes());
        bytes[frame * 8 + 4..][..4].copy_from_slice(&value.to_le_bytes());
    }
    fs::write(&payload, &bytes).unwrap();
    // One block holds all 3,000 frames.
    let mut hash = Sha256::new();
    hash.update(&bytes);
    fs::write(cache_file(&cache, "blocks"), hash.finish()).unwrap();
    reseal(&cache);
    let loaded = streamed(&cache, &source);
    let AudioAsset::Streamed(asset) = loaded.as_ref() else {
        panic!("expected a streamed asset");
    };
    let frames = asset.read_resident_frames().unwrap();
    assert_eq!(fs::read(&payload).unwrap(), bytes, "the cache was rebuilt");
    assert!(finite(&frames), "non-finite audio from the cache");
}

fn lie_or_cut(bytes: &mut Vec<u8>, rng: &mut Rng) {
    if rng.below(8) == 0 {
        bytes.truncate(rng.below(bytes.len()));
    } else {
        lie(bytes, 96, rng);
    }
}
