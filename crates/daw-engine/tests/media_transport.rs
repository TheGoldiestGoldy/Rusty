// SPDX-License-Identifier: GPL-3.0-or-later
//! Deterministic tests for the per-voice read-ahead transport.
//!
//! The protocol tests drive a [`VoiceProducer`] directly, so no assertion
//! depends on thread scheduling to reach its starvation state. The reader
//! thread is exercised separately with scheduling-independent waiting: those
//! tests only assert that the ring eventually fills, never when.
//!
//! The audio-thread contract (no allocation) is proven with an armed
//! counting allocator on the test thread; the reader thread allocates by
//! design and stays unguarded.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fs;
use std::io::{Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use daw_engine::StereoFrame;
use daw_engine::media::{
    AudioAsset, Direction, FrameStatus, MediaLoader, MediaTransport, SeamReader, SeamStatus,
    StreamedAsset, VoiceProducer, VoiceReader,
};

// ---------------------------------------------------------------- allocator

thread_local! {
    static ALLOC_GUARD: Cell<bool> = const { Cell::new(false) };
    static ALLOC_COUNT: Cell<u64> = const { Cell::new(0) };
}

struct GuardedAllocator;

// SAFETY: All allocation and release operations use System with the original
// arguments. The bookkeeping only updates preinitialized thread-local cells.
unsafe impl GlobalAlloc for GuardedAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ALLOC_GUARD.with(Cell::get) {
            ALLOC_COUNT.with(|count| count.set(count.get() + 1));
        }
        // SAFETY: The caller guarantees a valid nonzero allocation layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: The caller guarantees this pointer and layout match a live
        // allocation, and all allocations from this wrapper came from System.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if ALLOC_GUARD.with(Cell::get) {
            ALLOC_COUNT.with(|count| count.set(count.get() + 1));
        }
        // SAFETY: The caller guarantees the live allocation, layout and size
        // satisfy realloc's contract, and System owns the original allocation.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if ALLOC_GUARD.with(Cell::get) {
            ALLOC_COUNT.with(|count| count.set(count.get() + 1));
        }
        // SAFETY: The caller guarantees a valid nonzero allocation layout.
        unsafe { System.alloc_zeroed(layout) }
    }
}

#[global_allocator]
static ALLOCATOR: GuardedAllocator = GuardedAllocator;

/// Run one closure with the counting allocator armed for this thread only.
fn assert_no_alloc(run: impl FnOnce()) {
    ALLOC_GUARD.with(|guard| guard.set(true));
    ALLOC_COUNT.with(|count| count.set(0));
    run();
    ALLOC_GUARD.with(|guard| guard.set(false));
    let counted = ALLOC_COUNT.with(|count| count.get());
    assert_eq!(counted, 0, "the audio-thread consumer path allocated");
}

// ---------------------------------------------------------------- fixtures

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "rusty-media-transport-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn cache(&self) -> PathBuf {
        self.0.join("cache")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const RATE: u32 = 8_000;

/// A dense stereo signal: neighbouring frames always differ, so an
/// off-by-one read cannot pass by accident.
fn signal(index: usize) -> StereoFrame {
    let value = ((index * 37 + 11) % 1_000) as f32 / 500.0 - 1.0;
    StereoFrame {
        left: value,
        right: -value,
    }
}

fn constant(_index: usize) -> StereoFrame {
    StereoFrame {
        left: 1.0,
        right: -1.0,
    }
}

fn source_of(len: usize, sample: fn(usize) -> StereoFrame) -> Vec<StereoFrame> {
    (0..len).map(sample).collect()
}

/// Write a 16-bit stereo WAV with the given frames.
fn wave_file(path: &Path, rate: u32, frames: &[StereoFrame]) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut wav = hound::WavWriter::create(path, spec).unwrap();
    for frame in frames {
        let left = (frame.left.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        let right = (frame.right.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        wav.write_sample(left).unwrap();
        wav.write_sample(right).unwrap();
    }
    wav.finalize().unwrap();
}

/// The exact PCM a streamed asset must deliver, read through the asset's
/// own blocking reader: the transport must reproduce the cached bytes, not
/// the unquantised floats the test WAV was written from.
fn asset_pcm(asset: &std::sync::Arc<StreamedAsset>) -> Vec<StereoFrame> {
    let frames = asset.source_frame_count() as usize;
    let mut out = vec![StereoFrame::ZERO; frames];
    let mut reader = asset.blocking_reader().unwrap();
    let read = reader.read_at(0, &mut out).unwrap();
    assert_eq!(read, frames);
    out
}

/// Load a streamed asset through the 24B cache so tests run against real
/// cache files and checksums.
fn streamed_asset(cache: &Path, frames: &[StereoFrame]) -> std::sync::Arc<StreamedAsset> {
    let mut source_path = cache.to_owned();
    source_path.pop();
    source_path.push("source.wav");
    wave_file(&source_path, RATE, frames);
    let mut loader = MediaLoader::new(cache.to_owned(), true).with_resident_threshold(0);
    let asset = loader.load(&source_path, RATE).unwrap();
    let AudioAsset::Streamed(streamed) = asset.as_ref() else {
        panic!("expected a streamed asset");
    };
    std::sync::Arc::clone(streamed)
}

// ------------------------------------------------------- reference maths

/// Mirror of `drum_rack::hermite` used as the independent reference for the
/// transport's interpolated reads.
fn reference_hermite(xm1: f32, x0: f32, x1: f32, x2: f32, t: f32) -> f32 {
    let c1 = 0.5 * (x1 - xm1);
    let c2 = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
    let c3 = 0.5 * (x2 - xm1) + 1.5 * (x0 - x1);
    ((c3 * t + c2) * t + c1) * t + x0
}

/// Mirror of `drum_rack::read_interpolated` and therefore of the bracket
/// behaviour of `graph.rs::read_clip_frame`.
fn reference_read(source: &[StereoFrame], position: f64) -> StereoFrame {
    if !(0.0..source.len() as f64).contains(&position) {
        return StereoFrame::ZERO;
    }
    let index = position.floor() as isize;
    let fraction = (position - position.floor()) as f32;
    let at = |offset: isize| -> StereoFrame {
        let frame = index + offset;
        if frame < 0 || frame as usize >= source.len() {
            StereoFrame::ZERO
        } else {
            source[frame as usize]
        }
    };
    let (a, b, c, d) = (at(-1), at(0), at(1), at(2));
    StereoFrame {
        left: reference_hermite(a.left, b.left, c.left, d.left, fraction),
        right: reference_hermite(a.right, b.right, c.right, d.right, fraction),
    }
}

fn assert_pcm_eq(actual: &[StereoFrame], expected: &[StereoFrame]) {
    assert_eq!(actual.len(), expected.len());
    for (index, (a, b)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(
            (a.left.to_bits(), a.right.to_bits()),
            (b.left.to_bits(), b.right.to_bits()),
            "frame {index}"
        );
    }
}

/// Largest adjacent-sample step of either channel across an output.
fn largest_step(output: &[StereoFrame]) -> f32 {
    let mut largest = 0.0f32;
    for pair in output.windows(2) {
        largest = largest
            .max((pair[0].left - pair[1].left).abs())
            .max((pair[0].right - pair[1].right).abs());
    }
    largest
}

// ------------------------------------------------------- paced producer

/// Deterministic stand-in for the reader thread: pushes tagged segments as
/// the voice's published boundary advances, at most `window` source frames
/// beyond it, exactly like the real reader's two-second fill.
struct PacedProducer<'a> {
    source: &'a [StereoFrame],
    producer: VoiceProducer,
    generation: u32,
    reversed: bool,
    next: i64,
    window: u64,
}

impl PacedProducer<'_> {
    fn new(
        source: &[StereoFrame],
        producer: VoiceProducer,
        start: u64,
        reversed: bool,
        window: u64,
    ) -> PacedProducer<'_> {
        PacedProducer {
            source,
            producer,
            generation: 0,
            reversed,
            next: if reversed {
                (start + 2).min(source.len() as u64 - 1) as i64
            } else {
                start.saturating_sub(1) as i64
            },
            window,
        }
    }

    /// Push segments while the voice's ring has room within the window.
    fn advance(&mut self, boundary: i64) {
        let horizon = if self.reversed {
            (boundary - self.window as i64 + 1).max(0)
        } else {
            boundary.saturating_add(self.window as i64)
        };
        loop {
            let take = if self.reversed {
                if self.next < horizon {
                    break;
                }
                1_024usize.min((self.next - horizon + 1) as usize)
            } else {
                if self.next >= horizon || self.next >= self.source.len() as i64 {
                    break;
                }
                1_024usize
                    .min((horizon - self.next) as usize)
                    .min((self.source.len() as i64 - self.next) as usize)
            };
            let start = if self.reversed {
                self.next - take as i64 + 1
            } else {
                self.next
            };
            let slice: Vec<StereoFrame> = if self.reversed {
                ((start as usize)..(start as usize + take))
                    .rev()
                    .map(|index| self.source[index])
                    .collect()
            } else {
                self.source[start as usize..start as usize + take].to_vec()
            };
            if !self
                .producer
                .push_segment(self.generation, self.next, &slice)
            {
                break;
            }
            self.next = if self.reversed {
                start - 1
            } else {
                start + take as i64
            };
        }
    }
}

// ------------------------------------------------------------- protocol

#[test]
fn manual_producer_full_pass_matches_reference_bit_for_bit() {
    let fixture = Fixture::new();
    // Five seconds of audio against a two-second ring: the paced producer
    // exhausts the ring and refills as the voice advances.
    let source = source_of(40_000, signal);
    let asset = streamed_asset(&fixture.cache(), &source);
    let transport = MediaTransport::new(RATE);
    let (control, mut voice, producer) = transport.create_idle_voice(&asset, 0, Direction::Forward);
    voice
        .prepare_position(&asset, 0, Direction::Forward)
        .unwrap();
    voice.seek(0, Direction::Forward);
    let expected = asset_pcm(&asset);
    let mut paced = PacedProducer::new(&expected, producer, 0, false, transport.fill_frames());
    paced.generation = voice.generation();
    paced.next = asset.head().len() as i64;
    paced.advance(voice.published_boundary());
    assert_eq!(
        voice.buffered_frames(),
        0,
        "the opening block must use the RAM head"
    );
    let mut assembled = Vec::new();
    let mut blocks = 0;
    let block = 256usize;
    while assembled.len() < expected.len() {
        let mut out = vec![StereoFrame::ZERO; block];
        let before = voice.underrun_episodes();
        let report = voice.fill(&mut out);
        assert!(!report.episode);
        assert_eq!(voice.underrun_episodes(), before);
        let take = (expected.len() - assembled.len()).min(block);
        assembled.extend_from_slice(&out[..take]);
        drop(out);
        paced.advance(voice.published_boundary());
        blocks += 1;
        assert!(blocks < 400, "pass did not terminate");
    }
    // Compare the prepared opening, the head-to-ring handoff, and all refills.
    assert_pcm_eq(&assembled[..block], &expected[..block]);
    assert_pcm_eq(&assembled, &expected);
    assert_eq!(voice.source_frames(), expected.len() as u64);
    assert_eq!(voice.ring_capacity_bytes(), transport.ring_storage_bytes());
    drop(control);
    transport.shutdown();
}

#[test]
fn stale_generation_data_is_rejected_after_seek() {
    let fixture = Fixture::new();
    let source = source_of(4_000, signal);
    let asset = streamed_asset(&fixture.cache(), &source);
    let transport = MediaTransport::new(RATE);
    let (_control, mut voice, mut producer) =
        transport.create_idle_voice(&asset, 0, Direction::Forward);
    voice.seek(0, Direction::Forward);
    let old_generation = voice.generation();
    assert!(producer.push_segment(old_generation, 0, &source[..2_048]));

    // An in-flight read from the old position finishes after the seek.
    voice.seek(2_500, Direction::Forward);
    let late = vec![StereoFrame::ZERO; 64];
    assert!(producer.push_segment(old_generation, 2_048, &late));
    // The reader then supplies the current generation at the new position.
    let generation = voice.generation();
    let expected = asset_pcm(&asset);
    let mut next = 2_499i64;
    while next < expected.len() as i64 {
        let end = (next + 1_000).min(expected.len() as i64);
        let slice: Vec<StereoFrame> = expected[next as usize..end as usize].to_vec();
        assert!(producer.push_segment(generation, next, &slice));
        next = end;
    }

    let expected = asset_pcm(&asset);
    let mut out = vec![StereoFrame::ZERO; 1_000];
    let report = voice.fill(&mut out);
    assert_pcm_eq(&out, &expected[2_500..3_500]);
    assert_eq!(report.valid, 1_000);
    assert!(!report.episode, "stale data must not count as a gap");
    assert_eq!(voice.underrun_episodes(), 0);
    transport.shutdown();
}

#[test]
fn starvation_counts_one_episode_per_gap_and_recovers_within_step_bound() {
    let fixture = Fixture::new();
    let source = source_of(2_000, constant);
    let asset = streamed_asset(&fixture.cache(), &source);
    let transport = MediaTransport::new(RATE);
    let (_control, mut voice, mut producer) =
        transport.create_idle_voice(&asset, 0, Direction::Forward);
    voice.seek(0, Direction::Forward);
    let expected = asset_pcm(&asset);
    let generation = voice.generation();
    assert!(producer.push_segment(generation, 0, &expected[..128]));

    // First block: 128 valid frames, then the gap begins inside the block.
    let mut out = vec![StereoFrame::ZERO; 256];
    let report = voice.fill(&mut out);
    assert_eq!(report.valid, 128);
    assert_eq!(report.silent, 128);
    assert!(report.episode);
    let mut captured = out;
    // The continuous gap keeps the same episode.
    let mut out = vec![StereoFrame::ZERO; 256];
    let report = voice.fill(&mut out);
    assert_eq!(report.valid, 0);
    assert!(!report.episode);
    captured.extend_from_slice(&out);
    // The producer finally catches up with the awaited frame. The cursor
    // has advanced 256 + 256 frames, so the boundary is 511.
    let awaited = 511i64;
    let slice: Vec<StereoFrame> = expected[awaited as usize..].to_vec();
    assert!(producer.push_segment(generation, awaited, &slice));
    let mut out = vec![StereoFrame::ZERO; 512];
    let report = voice.fill(&mut out);
    assert_eq!(report.valid, 512);
    assert!(!report.episode);
    captured.extend_from_slice(&out);

    assert_eq!(voice.underrun_episodes(), 1);
    let step = largest_step(&captured);
    assert!(
        step <= 0.01,
        "largest recovery step {step} exceeds the -40 dBFS bound"
    );
    transport.shutdown();
}

#[test]
fn seek_into_unfilled_range_fades_in_within_step_bound() {
    let fixture = Fixture::new();
    let source = source_of(4_000, constant);
    let asset = streamed_asset(&fixture.cache(), &source);
    let transport = MediaTransport::new(RATE);
    let (_control, mut voice, mut producer) =
        transport.create_idle_voice(&asset, 0, Direction::Forward);
    voice.seek(0, Direction::Forward);
    let expected = asset_pcm(&asset);
    let generation = voice.generation();
    assert!(producer.push_segment(generation, 0, &expected[..64]));

    let mut warmup = vec![StereoFrame::ZERO; 64];
    voice.fill(&mut warmup);
    assert_pcm_eq(&warmup, &expected[..64]);

    // Seek into a range with no data, render a long silence, then supply.
    voice.seek(1_500, Direction::Forward);
    let generation = voice.generation();
    let mut captured = vec![warmup[63]];
    for _ in 0..2 {
        let mut out = vec![StereoFrame::ZERO; 256];
        let report = voice.fill(&mut out);
        assert_eq!(report.valid, 0);
        assert_eq!(report.silent, 256);
        captured.extend_from_slice(&out);
    }
    // The cursor advanced 512 frames from the seek, boundary 2_011.
    let awaited = 1_500i64 + 512 - 1;
    let slice: Vec<StereoFrame> = expected[awaited as usize..].to_vec();
    assert!(producer.push_segment(generation, awaited, &slice));
    let mut out = vec![StereoFrame::ZERO; 256];
    let report = voice.fill(&mut out);
    assert_eq!(report.valid, 256);
    captured.extend_from_slice(&out);

    assert_eq!(voice.underrun_episodes(), 1);
    let step = largest_step(&captured);
    assert!(
        step <= 0.01,
        "largest recovery step {step} exceeds the -40 dBFS bound"
    );
    // The old PCM fades out after the seek. After the scripted 512-frame
    // refill delay, the first available new frame already contributes.
    assert!(captured[1].left > 0.0);
    assert!(
        captured[129..=512]
            .iter()
            .all(|frame| *frame == StereoFrame::ZERO)
    );
    assert_ne!(captured[513], StereoFrame::ZERO);
    eprintln!("seek gap: 512 scripted frames; recovery step {step:.8} FS");
    transport.shutdown();
}

#[test]
fn eof_is_intentional_silence_without_underruns() {
    let fixture = Fixture::new();
    let source = source_of(700, signal);
    let asset = streamed_asset(&fixture.cache(), &source);
    let transport = MediaTransport::new(RATE);
    let (_control, mut voice, mut producer) =
        transport.create_idle_voice(&asset, 0, Direction::Forward);
    voice.seek(0, Direction::Forward);
    let expected = asset_pcm(&asset);
    assert!(producer.push_segment(voice.generation(), 0, &expected));

    let mut out = vec![StereoFrame::ZERO; 1_000];
    let report = voice.fill(&mut out);
    assert_eq!(report.valid, 700);
    assert_eq!(report.silent, 300);
    assert!(report.eof);
    assert!(!report.episode);
    assert_eq!(voice.underrun_episodes(), 0);
    assert_pcm_eq(&out[..700], &expected);
    assert!(out[700..].iter().all(|frame| *frame == StereoFrame::ZERO));
    transport.shutdown();
}

#[test]
fn reverse_pass_matches_reversed_reference_bit_for_bit() {
    let fixture = Fixture::new();
    let source = source_of(3_000, signal);
    let asset = streamed_asset(&fixture.cache(), &source);
    let transport = MediaTransport::new(RATE);
    let start = source.len() as u64 - 1;
    let (_control, mut voice, mut producer) =
        transport.create_idle_voice(&asset, start, Direction::Reverse);
    voice.seek(start, Direction::Reverse);
    let top = (source.len() - 1 + 2) as i64;
    let first = top.min(source.len() as i64 - 1);
    let expected = asset_pcm(&asset);
    let descending: Vec<StereoFrame> = (0..=first as usize)
        .rev()
        .map(|index| expected[index])
        .collect();
    assert!(producer.push_segment(voice.generation(), first, &descending));

    let mut assembled = Vec::new();
    let mut pending = expected.len();
    while pending > 0 {
        let mut out = vec![StereoFrame::ZERO; 256];
        let report = voice.fill(&mut out);
        assert!(!report.episode);
        let take = pending.min(256);
        assembled.extend_from_slice(&out[..take]);
        pending -= take;
    }
    let reversed: Vec<StereoFrame> = expected.iter().rev().copied().collect();
    assert_pcm_eq(&assembled, &reversed);
    assert_eq!(voice.underrun_episodes(), 0);
    transport.shutdown();
}

#[test]
fn interpolated_reads_match_reference_and_survive_varispeed() {
    let fixture = Fixture::new();
    let asset = streamed_asset(&fixture.cache(), &source_of(4_000, signal));
    let transport = MediaTransport::new(RATE);
    let expected = asset_pcm(&asset);
    for direction in [Direction::Forward, Direction::Reverse] {
        let reverse = direction == Direction::Reverse;
        let start = if reverse { 3_900 } else { 100 };
        for rate in [1.0, 0.05, 0.7, 4.0] {
            let (_control, mut voice, producer) =
                transport.create_idle_voice(&asset, start, direction);
            let mut paced = PacedProducer::new(&expected, producer, start, reverse, 16_000);
            paced.advance(voice.published_boundary());
            for index in 0..768 {
                let position = start as f64 + f64::from(index) * if reverse { -rate } else { rate };
                if index % 64 == 0 {
                    voice.advance_to(position);
                }
                assert_eq!(
                    voice.frame_at(position),
                    FrameStatus::Valid(reference_read(&expected, position)),
                    "{direction:?} rate {rate} at {position}"
                );
            }
        }
    }
    // Boundary and direct-path checks on a fresh voice with ascending
    // positions, including the first frame bracket that reads zero
    // outside the source like `graph.rs::read_clip_frame`.
    let (_edge_control, mut edge, mut edge_producer) =
        transport.create_idle_voice(&asset, 0, Direction::Forward);
    edge.seek(0, Direction::Forward);
    let mut next = 0i64;
    while next < expected.len() as i64 {
        let take = 1_024usize.min((expected.len() as i64 - next) as usize);
        let slice: Vec<StereoFrame> = expected[next as usize..next as usize + take].to_vec();
        assert!(edge_producer.push_segment(edge.generation(), next, &slice));
        next += take as i64;
    }
    edge.advance_to(0.0);
    let FrameStatus::Valid(frame) = edge.frame_at(0.0) else {
        panic!("position 0 must be readable");
    };
    assert_eq!(frame, expected[0]);
    // The first frames bracket reads zero outside the source, like
    // `graph.rs::read_clip_frame`.
    edge.advance_to(1.5);
    let FrameStatus::Valid(frame) = edge.frame_at(1.5) else {
        panic!("first frame must be readable");
    };
    assert_eq!(frame, reference_read(&expected, 1.5));
    for position in [1_500usize, 3_999] {
        edge.advance_to(position as f64);
        let FrameStatus::Valid(frame) = edge.frame_at(position as f64) else {
            panic!("position {position} must be readable");
        };
        assert_eq!(frame, expected[position]);
    }
    transport.shutdown();
}

#[test]
fn consumer_paths_do_not_allocate() {
    let fixture = Fixture::new();
    let source = source_of(2_000, constant);
    let asset = streamed_asset(&fixture.cache(), &source);
    let transport = MediaTransport::new(RATE);
    let (_control, mut voice, mut producer) =
        transport.create_idle_voice(&asset, 0, Direction::Forward);
    voice.seek(0, Direction::Forward);
    assert!(producer.push_segment(voice.generation(), 0, &asset_pcm(&asset)[..512]));
    assert_no_alloc(|| {
        // Normal read.
        let mut out = [StereoFrame::ZERO; 256];
        let report = voice.fill(&mut out);
        assert_eq!(report.valid, 256);
        // Seek, starvation and recovery bookkeeping.
        voice.seek(900, Direction::Forward);
        let mut out = [StereoFrame::ZERO; 64];
        let report = voice.fill(&mut out);
        assert_eq!(report.silent, 64);
        assert!(report.episode);
        // Interpolated path, including a gap and stale-data discards.
        voice.advance_to(512.0);
        let _ = voice.frame_at(512.0);
        voice.advance_to(513.5);
        let _ = voice.frame_at(513.5);
        // Retirement state change.
        voice.retire();
    });
    transport.shutdown();
}

#[test]
fn ring_capacity_covers_two_seconds_and_is_reported() {
    for rate in [8_000u32, 44_100, 48_000, 96_000] {
        let transport = MediaTransport::new(rate);
        let fill = transport.fill_frames();
        assert_eq!(fill, (2.0 * f64::from(rate)).ceil() as u64);
        let bytes = transport.ring_storage_bytes();
        // Two seconds of payload plus at least one full segment of slack.
        assert!(bytes >= fill as usize * 8 + 65_536);
    }
}

// ------------------------------------------------- seam and multi-voice

#[test]
fn seam_reader_covers_lookback_and_post_wrap_without_disturbing_cursors() {
    let fixture = Fixture::new();
    let source = source_of(20_000, signal);
    let asset = streamed_asset(&fixture.cache(), &source);
    let expected = asset_pcm(&asset);
    let loop_start = 2_000u64;
    let lookback = 1_000u64;
    let seam = SeamReader::new(&asset, loop_start, lookback, Direction::Forward).unwrap();

    // Post-wrap frames and the pre-loop look-back are both valid PCM.
    for position in [
        (loop_start - lookback) as f64,
        loop_start as f64 - 1.0,
        loop_start as f64,
        loop_start as f64 + 0.5,
    ] {
        let (frame, status) = seam.sample_interpolated(position);
        assert_eq!(status, SeamStatus::Valid, "position {position}");
        assert_eq!(
            frame,
            reference_read(&expected, position),
            "seam sample at {position}"
        );
    }
    // In range but outside the prepared window: unavailable, never garbage.
    let (frame, status) = seam.sample_interpolated(18_000.0);
    assert_eq!(status, SeamStatus::Unavailable);
    assert_eq!(frame, StereoFrame::ZERO);
    // Outside the source: intentional silence.
    let (_, status) = seam.sample_interpolated(source.len() as f64 + 10.0);
    assert_eq!(status, SeamStatus::OutOfRange);
    let (_, status) = seam.sample_interpolated(-1.0);
    assert_eq!(status, SeamStatus::OutOfRange);

    // A live voice cursor is undisturbed by seam sampling.
    let transport = MediaTransport::new(RATE);
    let (control, mut voice, mut producer) =
        transport.create_idle_voice(&asset, 0, Direction::Forward);
    voice.seek(0, Direction::Forward);
    let expected = asset_pcm(&asset);
    assert!(producer.push_segment(voice.generation(), 0, &expected[..512]));
    let mut out = vec![StereoFrame::ZERO; 256];
    voice.fill(&mut out);
    let buffered = voice.buffered_frames();
    let episodes = voice.underrun_episodes();
    for offset in 0..64 {
        let _ = seam.sample_interpolated(loop_start as f64 + f64::from(offset) * 0.5);
    }
    assert_eq!(voice.buffered_frames(), buffered);
    assert_eq!(voice.underrun_episodes(), episodes);
    assert_pcm_eq(&out, &expected[..256]);
    drop(control);
    transport.shutdown();
}

#[test]
fn a_prepared_voice_plays_without_retaining_the_file_backed_asset() {
    let fixture = Fixture::new();
    let pcm = source_of(40_000, signal);
    let asset = streamed_asset(&fixture.cache(), &pcm);
    let other = streamed_asset(&fixture.cache(), &pcm[..39_000]);
    let owner = std::sync::Arc::downgrade(&asset);
    let transport = MediaTransport::new(RATE);
    let (_control, mut voice, _producer) =
        transport.create_idle_voice(&asset, 0, Direction::Forward);
    assert!(
        voice
            .prepare_position(&other, 0, Direction::Forward)
            .is_err()
    );
    voice
        .prepare_position(&asset, 0, Direction::Forward)
        .unwrap();
    let expected = asset.head()[..64].to_vec();
    drop(asset);
    assert!(owner.upgrade().is_none());
    let mut block = [StereoFrame::ZERO; 64];
    assert_eq!(voice.fill(&mut block).valid, 64);
    assert_eq!(block.as_slice(), expected);
}

#[test]
fn two_voices_over_one_asset_keep_independent_cursors() {
    let fixture = Fixture::new();
    let source = source_of(4_000, signal);
    let asset = streamed_asset(&fixture.cache(), &source);
    let transport = MediaTransport::new(RATE);
    let (_first, mut voice_a, mut producer_a) =
        transport.create_idle_voice(&asset, 100, Direction::Forward);
    let (_second, mut voice_b, mut producer_b) =
        transport.create_idle_voice(&asset, 2_000, Direction::Forward);
    voice_a.seek(100, Direction::Forward);
    voice_b.seek(2_000, Direction::Forward);
    let expected = asset_pcm(&asset);
    assert!(producer_a.push_segment(voice_a.generation(), 99, &expected[99..2_099]));
    assert!(producer_b.push_segment(voice_b.generation(), 1_999, &expected[1_999..4_000]));

    let expected = asset_pcm(&asset);
    let mut out = vec![StereoFrame::ZERO; 128];
    assert_eq!(voice_a.fill(&mut out).valid, 128);
    assert_pcm_eq(&out, &expected[100..228]);
    let mut out = vec![StereoFrame::ZERO; 128];
    assert_eq!(voice_b.fill(&mut out).valid, 128);
    assert_pcm_eq(&out, &expected[2_000..2_128]);
    transport.shutdown();
}

// -------------------------------------------------------- reader thread

/// Wait until the reader thread has buffered at least `frames`, bounded by a
/// deadline so a wedged thread fails the test instead of hanging it.
fn wait_for_buffered(voice: &mut VoiceReader, frames: u64) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while voice.buffered_frames() < frames {
        assert!(
            Instant::now() < deadline,
            "reader thread did not fill the ring"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Render the whole source through the reader thread and compare bit for
/// bit. The wait never asserts when data arrives, only that it does.
fn drain_through_reader(voice: &mut VoiceReader, expected: &[StereoFrame]) {
    let mut assembled = Vec::new();
    let mut block = [StereoFrame::ZERO; 256];
    let mut deadline = Instant::now() + Duration::from_secs(15);
    while assembled.len() < expected.len() {
        let remaining = expected.len() - assembled.len();
        if voice.buffered_frames() < 256 && remaining > 256 {
            assert!(Instant::now() < deadline, "reader thread stopped filling");
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        let report = voice.fill(&mut block);
        assert!(!report.episode, "underrun while the reader should keep up");
        let take = remaining.min(256);
        assembled.extend_from_slice(&block[..take]);
        deadline = Instant::now() + Duration::from_secs(15);
    }
    assert_pcm_eq(&assembled, expected);
    assert_eq!(voice.underrun_episodes(), 0);
}

#[test]
fn reader_thread_fills_and_matches_reference() {
    let fixture = Fixture::new();
    let source = source_of(20_000, signal);
    let asset = streamed_asset(&fixture.cache(), &source);
    let transport = MediaTransport::new(RATE);
    let (_control, mut voice) = transport
        .create_voice(&asset, 0, Direction::Forward)
        .unwrap();
    voice.seek(0, Direction::Forward);
    wait_for_buffered(&mut voice, 16_000);
    drain_through_reader(&mut voice, &asset_pcm(&asset));
    transport.shutdown();
}

#[test]
fn reader_thread_reverse_fill_matches_reversed_reference() {
    let fixture = Fixture::new();
    let source = source_of(20_000, signal);
    let asset = streamed_asset(&fixture.cache(), &source);
    let transport = MediaTransport::new(RATE);
    let start = source.len() as u64 - 1;
    let (_control, mut voice) = transport
        .create_voice(&asset, start, Direction::Reverse)
        .unwrap();
    voice.seek(start, Direction::Reverse);
    wait_for_buffered(&mut voice, 16_000);
    let reversed: Vec<StereoFrame> = asset_pcm(&asset).iter().rev().copied().collect();
    drain_through_reader(&mut voice, &reversed);
    transport.shutdown();
}

#[test]
fn reader_thread_survives_cache_corruption_with_underruns() {
    let fixture = Fixture::new();
    let source = source_of(32_000, signal);
    let asset = streamed_asset(&fixture.cache(), &source);
    let transport = MediaTransport::new(RATE);
    let (_control, mut voice) = transport
        .create_voice(&asset, 0, Direction::Forward)
        .unwrap();
    voice.seek(0, Direction::Forward);
    wait_for_buffered(&mut voice, 16_000);
    let expected = asset_pcm(&asset);

    // Corrupt the PCM payload in place; the reader thread must fail its
    // verification, back off and leave the voice to count underruns.
    let pcm = cache_file(&fixture.cache(), "f32");
    let mut file = fs::OpenOptions::new().write(true).open(&pcm).unwrap();
    file.seek(std::io::SeekFrom::Start(20_000 * 8)).unwrap();
    file.write_all(&[0xAA]).unwrap();
    drop(file);

    // The already-buffered prefix still plays back exactly.
    let mut out = vec![StereoFrame::ZERO; 256];
    let report = voice.fill(&mut out);
    assert_eq!(report.valid, 256);
    assert_pcm_eq(&out, &expected[..256]);
    // Drain the remaining buffered data without asserting episodes.
    let deadline = Instant::now() + Duration::from_secs(15);
    while voice.buffered_frames() > 0 {
        assert!(Instant::now() < deadline, "draining did not finish");
        voice.fill(&mut out);
    }
    // Intentional EOF ends any gap left by draining. A new in-range
    // seek retries with another generation, but the corrupt cache still
    // cannot supply frames.
    voice.seek(voice.source_frames(), Direction::Forward);
    let at_end = voice.fill(&mut out[..1]);
    assert!(at_end.eof && !at_end.episode);
    voice.seek(20_000, Direction::Forward);
    let before = voice.underrun_episodes();
    let mut starved = vec![StereoFrame::ZERO; 256];
    let report = voice.fill(&mut starved);
    assert!(
        report.silent == 256,
        "no data may arrive from a corrupt cache"
    );
    assert_eq!(voice.underrun_episodes(), before + 1);
    transport.shutdown();
}

fn cache_file(cache: &Path, extension: &str) -> PathBuf {
    fs::read_dir(cache)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == extension))
        .unwrap()
}

#[test]
fn retired_voices_are_reclaimed_and_survivors_continue() {
    let fixture = Fixture::new();
    let source = source_of(45_000, signal);
    let asset = streamed_asset(&fixture.cache(), &source);
    let transport = MediaTransport::new(RATE);
    let (first, _first_reader) = transport
        .create_voice(&asset, 0, Direction::Forward)
        .unwrap();
    let (_second, mut survivor) = transport
        .create_voice(&asset, 1_000, Direction::Forward)
        .unwrap();
    assert_eq!(transport.registered_voice_count(), 2);
    wait_for_buffered(&mut survivor, 16_000);
    first.retire();
    let deadline = Instant::now() + Duration::from_secs(2);
    while transport.registered_voice_count() != 1 {
        assert!(Instant::now() < deadline, "retired slot was retained");
        std::thread::sleep(Duration::from_millis(1));
    }

    // The seek is past both the head and the initial offset window. The
    // old prefetched generation cannot satisfy it either.
    let start = 25_000;
    survivor.seek(start as u64, Direction::Forward);
    survivor.advance_to(start as f64);
    wait_for_buffered(&mut survivor, 1_024);
    let mut out = [StereoFrame::ZERO; 256];
    assert_eq!(survivor.fill(&mut out).valid, 256);
    assert_pcm_eq(&out, &asset_pcm(&asset)[start..start + 256]);
    assert_eq!(survivor.underrun_episodes(), 0);
    transport.shutdown();
}

#[test]
fn reverse_interpolation_crosses_segment_boundaries_without_losing_overlap() {
    let fixture = Fixture::new();
    let asset = streamed_asset(&fixture.cache(), &source_of(4_000, signal));
    let pcm = asset_pcm(&asset);
    let transport = MediaTransport::new(RATE);
    let (_control, mut voice, mut producer) =
        transport.create_idle_voice(&asset, 2_000, Direction::Reverse);
    for top in (1_803..=2_002).rev().step_by(5) {
        let span: Vec<_> = (top - 4..=top).rev().map(|index| pcm[index]).collect();
        assert!(producer.push_segment(voice.generation(), top as i64, &span));
    }
    voice.advance_to(2_000.0);
    for step in 0..250 {
        let position = 2_000.0 - f64::from(step) * 0.7;
        assert_eq!(
            voice.frame_at(position),
            FrameStatus::Valid(reference_read(&pcm, position)),
            "reverse position {position}"
        );
    }
}

#[test]
fn starvation_step_bound_includes_the_previous_render_block() {
    let fixture = Fixture::new();
    let asset = streamed_asset(&fixture.cache(), &source_of(1_000, constant));
    let pcm = asset_pcm(&asset);
    let transport = MediaTransport::new(RATE);
    let (_control, mut voice, mut producer) =
        transport.create_idle_voice(&asset, 0, Direction::Forward);
    assert!(producer.push_segment(voice.generation(), 0, &pcm[..64]));
    let mut previous = [StereoFrame::ZERO; 64];
    assert_eq!(voice.fill(&mut previous).valid, 64);
    let mut gap = [StereoFrame::ZERO; 128];
    assert!(voice.fill(&mut gap).episode);
    let mut captured = vec![previous[63]];
    captured.extend(gap);
    let step = largest_step(&captured);
    assert!(step <= 0.01, "cross-block recovery step {step}");
}

#[test]
fn full_or_eof_voice_does_not_prevent_later_voice_from_filling() {
    for length in [12_000, 32_000] {
        let fixture = Fixture::new();
        let asset = streamed_asset(&fixture.cache(), &source_of(length, signal));
        let transport = MediaTransport::new(RATE);
        let target = (length as u64).min(transport.fill_frames());
        let (_first_control, mut first) = transport
            .create_voice(&asset, 0, Direction::Forward)
            .unwrap();
        wait_for_buffered(&mut first, target);
        let (_second_control, mut second) = transport
            .create_voice(&asset, 0, Direction::Forward)
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while second.buffered_frames() < target && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            second.buffered_frames(),
            target,
            "first voice stalled the reader"
        );
    }
}

#[test]
fn stale_cleanup_budget_is_shared_by_the_whole_block() {
    let fixture = Fixture::new();
    let asset = streamed_asset(&fixture.cache(), &source_of(1_000, constant));
    let pcm = asset_pcm(&asset);
    let transport = MediaTransport::new(RATE);
    let (_control, mut voice, mut producer) =
        transport.create_idle_voice(&asset, 0, Direction::Forward);
    for frame in 0..80 {
        assert!(producer.push_segment(voice.generation(), frame, &pcm[..1]));
    }
    voice.seek(0, Direction::Forward);
    assert!(producer.push_segment(voice.generation(), 0, &pcm[..256]));
    let mut block = [StereoFrame::ZERO; 16];
    assert_eq!(voice.fill(&mut block).valid, 0);
    assert_eq!(voice.fill(&mut block).valid, 0);
    assert_eq!(voice.fill(&mut block).valid, 16);
}

#[test]
fn prepared_window_to_ring_parity_with_mixed_interpolation_brackets() {
    let fixture = Fixture::new();
    let asset = streamed_asset(&fixture.cache(), &source_of(40_000, signal));
    let pcm = asset_pcm(&asset);
    let transport = MediaTransport::new(RATE);
    let span = asset.head().len();

    for direction in [Direction::Forward, Direction::Reverse] {
        let reverse = direction == Direction::Reverse;
        let start = if reverse { 30_000 } else { span as u64 - 9 };
        let (_control, mut voice, mut producer) =
            transport.create_idle_voice(&asset, 0, Direction::Forward);
        let offset = if reverse { start } else { 0 };
        voice.prepare_position(&asset, offset, direction).unwrap();
        voice.seek(start, direction);
        let generation = voice.generation();
        let boundary = if reverse {
            start as usize + 3 - span
        } else {
            span
        };
        // File frames overlap neither prepared window. Brackets must pick
        // the right source for each sample, including the first mixed one.
        if reverse {
            let tail: Vec<_> = (boundary - 512..boundary)
                .rev()
                .map(|index| pcm[index])
                .collect();
            assert!(producer.push_segment(generation, boundary as i64 - 1, &tail));
        } else {
            assert!(producer.push_segment(
                generation,
                boundary as i64,
                &pcm[boundary..boundary + 512]
            ));
        }
        let count = if reverse { span + 100 } else { 80 };
        for index in 0..count {
            let position = start as f64 + index as f64 * if reverse { -0.999 } else { 0.7 };
            if index % 64 == 0 {
                voice.advance_to(position);
            }
            assert_eq!(
                voice.frame_at(position),
                FrameStatus::Valid(reference_read(&pcm, position))
            );
        }
        assert_eq!(voice.underrun_episodes(), 0);
    }
}

#[test]
fn repeated_direction_seeks_with_full_ring_and_late_reads_use_prepared_pcm() {
    let fixture = Fixture::new();
    let asset = streamed_asset(&fixture.cache(), &source_of(45_000, signal));
    let pcm = asset_pcm(&asset);
    let transport = MediaTransport::new(RATE);
    let (_control, mut voice, mut producer) =
        transport.create_idle_voice(&asset, 0, Direction::Forward);
    let wrong = vec![
        StereoFrame {
            left: 5.0,
            right: -5.0
        };
        8_192
    ];
    let first_generation = voice.generation();
    assert!(producer.push_segment(first_generation, 0, &wrong));
    assert!(producer.push_segment(first_generation, 8_192, &wrong));
    assert!(!producer.push_segment(first_generation, 16_384, &wrong));
    voice
        .prepare_position(&asset, 30_000, Direction::Reverse)
        .unwrap();
    voice.seek(20_000, Direction::Forward);
    let superseded = voice.generation();
    voice.seek(30_000, Direction::Reverse);
    let mut block = [StereoFrame::ZERO; 128];
    // Two old full segments are reclaimed within the shared block budget.
    assert_no_alloc(|| {
        assert_eq!(voice.fill(&mut block).valid, 128);
        for (index, frame) in block.iter().enumerate() {
            assert_eq!(*frame, pcm[30_000 - index]);
        }
    });
    let cursor = 29_872i64;
    assert!(producer.push_segment(superseded, cursor + 2, &wrong));
    assert_eq!(voice.fill(&mut block).valid, 128);
    for (index, frame) in block.iter().enumerate() {
        assert_eq!(*frame, pcm[cursor as usize - index]);
    }
    assert_eq!(voice.underrun_episodes(), 0);
}

#[test]
fn varispeed_short_gap_and_sign_changing_seek_are_continuous_across_blocks() {
    let fixture = Fixture::new();
    let source = source_of(2_000, |index| {
        if index < 1_000 {
            constant(index)
        } else {
            StereoFrame {
                left: -1.0,
                right: 1.0,
            }
        }
    });
    let asset = streamed_asset(&fixture.cache(), &source);
    let pcm = asset_pcm(&asset);
    let transport = MediaTransport::new(RATE);
    let (_control, mut voice, mut producer) =
        transport.create_idle_voice(&asset, 200, Direction::Forward);
    assert!(producer.push_segment(0, 199, &pcm[199..225]));
    voice.advance_to(200.0);
    let FrameStatus::Valid(warm) = voice.frame_at(220.5) else {
        panic!("warm PCM missing")
    };
    let mut captured = vec![warm];
    voice.advance_to(230.5);
    for index in 0..3 {
        let FrameStatus::Unavailable(tail) = voice.frame_at(230.5 + f64::from(index) * 0.5) else {
            panic!("expected disk gap")
        };
        captured.push(tail);
    }
    assert_eq!(voice.underrun_episodes(), 1);
    voice.seek(1_500, Direction::Reverse);
    let reverse: Vec<_> = (1_300..=1_502).rev().map(|index| pcm[index]).collect();
    assert!(producer.push_segment(voice.generation(), 1_502, &reverse));
    for index in 0..240 {
        let position = 1_500.0 - f64::from(index) * 0.5;
        if index % 32 == 0 {
            voice.advance_to(position);
        }
        let FrameStatus::Valid(frame) = voice.frame_at(position) else {
            panic!("seek PCM missing")
        };
        captured.push(frame);
    }
    assert_eq!(captured.last(), Some(&pcm[1_400]));
    let step = largest_step(&captured);
    assert!(step <= 0.01, "varispeed recovery step {step}");
    eprintln!("varispeed cross-block gap and reverse seek: recovery step {step:.8} FS");
}

#[test]
fn integer_read_keeps_the_next_fractional_bracket_across_ring_segments() {
    let fixture = Fixture::new();
    let asset = streamed_asset(&fixture.cache(), &source_of(24_000, signal));
    let pcm = asset_pcm(&asset);
    let transport = MediaTransport::new(RATE);
    for direction in [Direction::Forward, Direction::Reverse] {
        let (_control, mut voice, mut producer) =
            transport.create_idle_voice(&asset, 8_192, direction);
        let fractional = if direction == Direction::Forward {
            assert!(producer.push_segment(0, 0, &pcm[..8_192]));
            assert!(producer.push_segment(0, 8_192, &pcm[8_192..16_384]));
            8_192.5
        } else {
            let first: Vec<_> = (8_193..=16_384).rev().map(|index| pcm[index]).collect();
            let second: Vec<_> = (1..=8_192).rev().map(|index| pcm[index]).collect();
            assert!(producer.push_segment(0, 16_384, &first));
            assert!(producer.push_segment(0, 8_192, &second));
            8_191.5
        };
        voice.advance_to(8_192.0);
        assert_eq!(voice.frame_at(8_192.0), FrameStatus::Valid(pcm[8_192]));
        assert_eq!(
            voice.frame_at(fractional),
            FrameStatus::Valid(reference_read(&pcm, fractional)),
            "{direction:?} lost an available neighboring frame"
        );
        assert_eq!(voice.underrun_episodes(), 0);
    }
}

#[test]
fn an_in_range_seek_during_a_continuous_gap_does_not_count_twice() {
    let fixture = Fixture::new();
    let asset = streamed_asset(&fixture.cache(), &source_of(2_000, constant));
    let pcm = asset_pcm(&asset);
    let transport = MediaTransport::new(RATE);
    let (_control, mut voice, mut producer) =
        transport.create_idle_voice(&asset, 100, Direction::Forward);
    let mut block = [StereoFrame::ZERO; 16];
    assert!(voice.fill(&mut block).episode);
    voice.seek(500, Direction::Reverse);
    assert!(!voice.fill(&mut block).episode);
    voice.seek(250, Direction::Forward);
    assert!(!voice.fill(&mut block).episode);
    assert_eq!(voice.underrun_episodes(), 1);
    let boundary = voice.published_boundary();
    assert!(producer.push_segment(
        voice.generation(),
        boundary,
        &pcm[boundary as usize..boundary as usize + 18],
    ));
    assert_eq!(voice.fill(&mut block).valid, 16);
    assert!(voice.fill(&mut block).episode);
    assert_eq!(voice.underrun_episodes(), 2);
}

#[test]
fn reverse_seam_prepares_lookback_above_the_wrap_frame() {
    let fixture = Fixture::new();
    let asset = streamed_asset(&fixture.cache(), &source_of(40_000, signal));
    let pcm = asset_pcm(&asset);
    let seam = SeamReader::new(&asset, 20_000, 8_000, Direction::Reverse).unwrap();
    assert_eq!(seam.sample_direct(28_000), (pcm[28_000], SeamStatus::Valid));
    for position in [19_999.5, 20_000.0, 28_000.5] {
        assert_eq!(
            seam.sample_interpolated(position),
            (reference_read(&pcm, position), SeamStatus::Valid),
            "position {position}"
        );
    }

    assert!(SeamReader::new(&asset, 20_000, 15_997, Direction::Reverse).is_err());
    let eof = SeamReader::new(&asset, 39_998, 8_000, Direction::Reverse).unwrap();
    assert_eq!(
        eof.sample_interpolated(39_999.5),
        (reference_read(&pcm, 39_999.5), SeamStatus::Valid)
    );
}

#[test]
fn seam_preparation_requires_the_in_range_post_wrap_bracket() {
    let fixture = Fixture::new();
    let asset = streamed_asset(&fixture.cache(), &source_of(24_000, signal));
    let pcm = asset_pcm(&asset);
    assert!(SeamReader::new(&asset, 20_000, 15_997, Direction::Forward).is_err());
    let seam = SeamReader::new(&asset, 20_000, 15_996, Direction::Forward).unwrap();
    assert_eq!(
        seam.sample_interpolated(20_000.5),
        (reference_read(&pcm, 20_000.5), SeamStatus::Valid)
    );
    let eof = SeamReader::new(&asset, 23_999, 1, Direction::Forward).unwrap();
    assert_eq!(
        eof.sample_interpolated(23_999.5),
        (reference_read(&pcm, 23_999.5), SeamStatus::Valid)
    );
    assert!(SeamReader::new(&asset, 24_000, 1, Direction::Forward).is_err());
}

#[test]
fn active_recovery_continues_across_eof_without_counting_a_boundary_gap() {
    let fixture = Fixture::new();
    let source = source_of(512, |index| {
        if index < 64 {
            constant(index)
        } else {
            StereoFrame::ZERO
        }
    });
    let asset = streamed_asset(&fixture.cache(), &source);
    let pcm = asset_pcm(&asset);
    let transport = MediaTransport::new(RATE);
    for interpolated in [false, true] {
        for available in [false, true] {
            let (_control, mut voice, mut producer) =
                transport.create_idle_voice(&asset, 0, Direction::Forward);
            assert!(producer.push_segment(0, 0, &pcm[..64]));
            let mut warm = [StereoFrame::ZERO; 32];
            assert_eq!(voice.fill(&mut warm).valid, 32);
            voice.seek(496, Direction::Forward);
            if available {
                assert!(producer.push_segment(voice.generation(), 495, &pcm[495..]));
            }
            let mut tail = [StereoFrame::ZERO; 160];
            if interpolated {
                for (offset, frame) in tail.iter_mut().enumerate() {
                    let position = (496 + offset) as f64 + 0.5;
                    if offset.is_multiple_of(32) {
                        voice.advance_to(position);
                    }
                    *frame = match voice.frame_at(position) {
                        FrameStatus::Valid(frame) if offset < 16 && available => frame,
                        FrameStatus::Unavailable(frame) if offset < 16 && !available => frame,
                        FrameStatus::OutOfRange(frame) if offset >= 16 => frame,
                        status => panic!("unexpected status at {position}: {status:?}"),
                    };
                }
            } else {
                let report = voice.fill(&mut tail);
                assert!(report.eof);
                assert_eq!(report.episode, !available);
            }
            assert_eq!(voice.underrun_episodes(), u64::from(!available));
            let mut output = vec![warm[31]];
            output.extend(tail);
            let step = largest_step(&output);
            assert!(step <= 0.01, "seek-gap-to-EOF recovery step {step}");
            eprintln!(
                "EOF recovery step {step:.8} FS, interpolated {interpolated}, data available {available}"
            );
            assert_eq!(tail[159], StereoFrame::ZERO);
        }
    }
}

#[test]
fn integer_varispeed_position_preserves_hermite_signed_zero_parity() {
    let fixture = Fixture::new();
    let asset = streamed_asset(&fixture.cache(), &source_of(8, signal));
    let transport = MediaTransport::new(RATE);
    let (_control, mut voice, mut producer) =
        transport.create_idle_voice(&asset, 1, Direction::Forward);
    let mut pcm = [StereoFrame::ZERO; 8];
    pcm[1].left = -0.0;
    assert!(producer.push_segment(0, 0, &pcm));
    voice.advance_to(1.0);
    let FrameStatus::Valid(frame) = voice.frame_at(1.0) else {
        panic!("buffered frame must be valid");
    };
    let expected = reference_hermite(0.0, -0.0, 0.0, 0.0, 0.0);
    assert_eq!(frame.left.to_bits(), expected.to_bits());
}

#[test]
fn integer_varispeed_seam_position_matches_resident_hermite_bits() {
    let fixture = Fixture::new();
    let path = fixture.0.join("signed-zero.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut wav = hound::WavWriter::create(&path, spec).unwrap();
    for index in 0..8 {
        wav.write_sample(if index == 4 { -0.0_f32 } else { 0.0 })
            .unwrap();
        wav.write_sample(0.0_f32).unwrap();
    }
    wav.finalize().unwrap();
    let mut loader = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
    let loaded = loader.load(&path, RATE).unwrap();
    let AudioAsset::Streamed(asset) = loaded.as_ref() else {
        panic!("expected streamed PCM")
    };
    assert_eq!(asset.head()[4].left.to_bits(), (-0.0_f32).to_bits());
    let seam = SeamReader::new(asset, 4, 1, Direction::Forward).unwrap();
    let (frame, status) = seam.sample_interpolated(4.0);
    assert_eq!(status, SeamStatus::Valid);
    let expected = reference_hermite(0.0, -0.0, 0.0, 0.0, 0.0);
    assert_eq!(frame.left.to_bits(), expected.to_bits());
    let (frame, status) = seam.sample_direct(4);
    assert_eq!(status, SeamStatus::Valid);
    assert_eq!(frame.left.to_bits(), (-0.0_f32).to_bits());
}
