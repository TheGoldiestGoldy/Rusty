// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-voice disk read-ahead transport for streamed assets.
//!
//! This stage owns the realtime contract between a playback voice and one
//! normal-priority reader thread:
//!
//! - [`MediaTransport`] (control thread) owns the reader thread and a registry
//!   of voices. It allocates each SPSC ring, attaches shared PCM windows,
//!   and joins the thread off the audio path.
//! - The reader thread owns all file handles and reusable I/O buffers. It
//!   services the emptiest voice first, reads through the checksummed
//!   [`BlockingReader`] in roughly 64 KiB segments, and keeps each ring filled
//!   two seconds of source frames ahead of the voice's published position in
//!   its playback direction. It never blocks, locks, allocates or joins on
//!   behalf of the audio thread.
//! - [`VoiceReader`] consumes on the audio thread. Its render and seek
//!   paths use only preallocated storage and atomics. The ring carries
//!   tagged segments (generation, first frame,
//!   count), so data from an in-flight read that finished after a seek is
//!   rejected instead of played.
//!
//! Forward voices buffer ascending frames; reverse voices buffer descending
//! frames so that the frames a voice finishes first always sit at the ring's
//! reclaimable front. Both directions share one fill window of two seconds of
//! source frames; at high varispeed the same window covers less wall-clock
//! time, which is why capacity is reported in source frames.
//!
//! Intentional silence (positions outside the source) never counts as an
//! underrun. A starvation episode is counted once per transition into a gap;
//! the declick envelope bridges block boundaries. Its contribution to the
//! adjacent-sample step is bounded at -40 dBFS for normalized PCM.
//!
//! Arrangement, Session, export, recording and the graph itself are later
//! integration stages; nothing in the product calls this module yet.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};

use crate::drum_rack::hermite;
use crate::graph::StereoFrame;

use super::cache::{SampleWindow, StreamedAsset};
use super::pcm::decode_frame;

/// Source-frame window each ring keeps filled ahead of the voice.
pub const RING_SECONDS: f64 = 2.0;
/// Frames per delivered segment: 8192 frames is 64 KiB of stereo PCM.
const SEGMENT_FRAMES: usize = 8192;
/// Segment tag: generation, first source frame, frame count (4 + 8 + 4).
const SEGMENT_HEADER_BYTES: usize = 16;
/// Shared across every sample, seek cleanup and publication in a render block.
const MAX_STALE_SEGMENTS_PER_BLOCK: usize = 32;
const MAX_RECLAIM_BYTES_PER_BLOCK: usize = (SEGMENT_HEADER_BYTES + SEGMENT_FRAMES * 8) * 2;
/// Frames kept available at or below the published position so the
/// interpolation bracket never needs data that was already reclaimed.
const BRACKET_BEHIND: i64 = 1;
/// Frames kept available above a reverse voice's position for the same reason.
const BRACKET_AHEAD: i64 = 2;
/// Shortest fade applied at a starvation boundary.
pub const FADE_MIN_FRAMES: u32 = 64;
/// Adjacent-sample step bound across a fade: -40 dBFS.
pub const FADE_STEP_LIMIT: f32 = 0.01;
/// Idle reader sleep when every ring is filled.
const IDLE_SLEEP: Duration = Duration::from_millis(2);

/// Playback direction through the source, published with each position.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Forward,
    Reverse,
}

impl Direction {
    fn discriminant(self) -> u32 {
        u32::from(self == Direction::Reverse)
    }
}

/// Result of one plain-path render block.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FillReport {
    /// Frames backed by valid PCM (prepared windows, ring and recovery fades).
    pub valid: usize,
    /// Frames without source PCM, including intentional silence and fade-out tails.
    pub silent: usize,
    /// A starvation episode began in this block.
    pub episode: bool,
    /// The render crossed the end of the source.
    pub eof: bool,
}

/// Result of one interpolated source read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FrameStatus {
    /// A PCM frame; source-boundary brackets read as zero, matching
    /// `graph.rs::read_clip_frame`.
    Valid(StereoFrame),
    /// The position is outside the source: intentional silence.
    OutOfRange,
    /// The source frame is missing. Render the returned fade-out or silence.
    Unavailable(StereoFrame),
}

/// Result of one seam sample.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SeamStatus {
    Valid,
    OutOfRange,
    Unavailable,
}

/// Voice state shared between the audio/control threads and the reader.
#[derive(Debug)]
struct VoiceShared {
    /// Retention and fill boundary in source frames; advanced by the audio
    /// thread. Forward: the lowest frame still needed. Reverse: the highest.
    position: AtomicI64,
    /// Even values publish a generation. Odd values mark a seek in progress.
    sequence: AtomicU64,
    direction: AtomicU32,
    active: AtomicBool,
}

impl VoiceShared {
    fn new(position: i64, direction: Direction) -> Arc<Self> {
        Arc::new(Self {
            position: AtomicI64::new(position),
            sequence: AtomicU64::new(0),
            direction: AtomicU32::new(direction.discriminant()),
            active: AtomicBool::new(true),
        })
    }

    fn publish_seek(&self, generation: u32, position: i64, direction: Direction) {
        let sequence = u64::from(generation) * 2;
        // A single audio-thread writer publishes the whole seek. Sequential
        // consistency keeps the position and direction between the two markers
        // in the reader's view too. Ordinary position updates use the same order.
        self.sequence
            .store(sequence.wrapping_sub(1), Ordering::SeqCst);
        self.position.store(position, Ordering::SeqCst);
        self.direction
            .store(direction.discriminant(), Ordering::SeqCst);
        self.sequence.store(sequence, Ordering::SeqCst);
    }

    fn request(&self) -> Option<(u32, i64, bool)> {
        let sequence = self.sequence.load(Ordering::SeqCst);
        if sequence & 1 != 0 {
            return None;
        }
        let position = self.position.load(Ordering::SeqCst);
        let reverse = self.direction.load(Ordering::SeqCst) != 0;
        (sequence == self.sequence.load(Ordering::SeqCst)).then_some((
            (sequence / 2) as u32,
            position,
            reverse,
        ))
    }
}

/// Control-thread handle for one voice.
#[derive(Debug)]
pub struct VoiceControl {
    shared: Arc<VoiceShared>,
}

impl VoiceControl {
    /// Retire the voice. The reader thread stops servicing it and reclaims
    /// its ring and file handles off the audio path. Idempotent.
    pub fn retire(&self) {
        self.shared.active.store(false, Ordering::Release);
    }
}

impl Drop for VoiceControl {
    fn drop(&mut self) {
        self.retire();
    }
}

/// Off-thread producer side of one voice ring. The reader thread uses this
/// internally; tests and offline tooling may fill a voice deterministically.
/// Never call from the audio thread. `start` names the source frame at the
/// payload's first byte; forward segments carry ascending frames, reverse
/// segments carry descending frames.
#[derive(Debug)]
pub struct VoiceProducer {
    producer: Producer<u8>,
    scratch: Vec<u8>,
}

impl VoiceProducer {
    /// Total ring capacity in bytes.
    pub fn capacity_bytes(&self) -> usize {
        self.producer.buffer().capacity()
    }

    /// Publish one tagged segment (header plus PCM frames). Returns false
    /// and keeps the data when the ring cannot fit it or a segment is
    /// oversized.
    pub fn push_segment(&mut self, generation: u32, start: i64, frames: &[StereoFrame]) -> bool {
        if frames.is_empty() || frames.len() > SEGMENT_FRAMES {
            return false;
        }
        let total = SEGMENT_HEADER_BYTES + frames.len() * 8;
        if self.producer.slots() < total {
            return false;
        }
        self.scratch.clear();
        self.scratch.extend_from_slice(&generation.to_le_bytes());
        self.scratch.extend_from_slice(&start.to_le_bytes());
        self.scratch
            .extend_from_slice(&(frames.len() as u32).to_le_bytes());
        for frame in frames {
            self.scratch.extend_from_slice(&frame.left.to_le_bytes());
            self.scratch.extend_from_slice(&frame.right.to_le_bytes());
        }
        use std::io::Write as _;
        self.producer.write_all(&self.scratch).is_ok()
    }
}

#[derive(Clone, Copy, Debug)]
struct Segment {
    generation: u32,
    start: i64,
    remaining: usize,
}

impl Segment {
    fn bytes(self) -> usize {
        self.remaining * 8
    }
}

/// Copy `out.len()` bytes starting at ring byte `offset`, handling the
/// wrap between the consumer's two slices. Peeks: nothing is consumed.
fn ring_bytes(consumer: &mut Consumer<u8>, offset: usize, out: &mut [u8]) -> bool {
    if offset + out.len() > consumer.slots() {
        return false;
    }
    let Ok(chunk) = consumer.read_chunk(offset + out.len()) else {
        return false;
    };
    let (first, second) = chunk.as_slices();
    if offset < first.len() {
        let from_first = (first.len() - offset).min(out.len());
        out[..from_first].copy_from_slice(&first[offset..offset + from_first]);
        if from_first < out.len() {
            let tail = out.len() - from_first;
            out[from_first..].copy_from_slice(&second[..tail]);
        }
    } else {
        let start = offset - first.len();
        out.copy_from_slice(&second[start..start + out.len()]);
    }
    true
}

/// Audio-thread consumer for one voice. The control thread owns construction,
/// window preparation, and drop, including eventual graph retirement.
#[derive(Debug)]
pub struct VoiceReader {
    consumer: Consumer<u8>,
    shared: Arc<VoiceShared>,
    asset: Arc<StreamedAsset>,
    windows: Vec<(i64, Arc<SampleWindow>)>,
    frames: u64,
    ring_bytes: usize,
    generation: u32,
    reversed: bool,
    play_cursor: i64,
    head: Option<Segment>,
    stale_segments: usize,
    reclaim_bytes: usize,
    // Preserve the last interpolation bracket when it spans two ring
    // segments and reading the second segment reclaims the first.
    bracket: [Option<(i64, StereoFrame)>; 4],
    starving: bool,
    episodes: u64,
    output: Recovery,
}

#[derive(Debug, Default)]
struct Recovery {
    last: Option<StereoFrame>,
    blend: Option<(StereoFrame, f64)>,
}

impl Recovery {
    fn start(&mut self) {
        self.blend = Some((self.last.unwrap_or(StereoFrame::ZERO), 0.0));
    }

    fn render(&mut self, frame: StereoFrame) -> StereoFrame {
        let output = if let Some((origin, previous_gain)) = self.blend {
            let left = f64::from(frame.left) - f64::from(origin.left);
            let right = f64::from(frame.right) - f64::from(origin.right);
            let distance = left.abs().max(right.abs());
            // Only the gain change is a recovery step. Native PCM differences
            // still contribute to the output, scaled by the preceding gain.
            // Leave room for the final f32 rounding at normalized levels.
            let limit = f64::from(FADE_STEP_LIMIT - f32::EPSILON);
            let step = (1.0 / f64::from(FADE_MIN_FRAMES)).min(limit / distance);
            let gain = (previous_gain + step).min(1.0);
            self.blend = (gain < 1.0).then_some((origin, gain));
            if gain == 1.0 {
                frame
            } else {
                StereoFrame {
                    left: (f64::from(origin.left) + left * gain) as f32,
                    right: (f64::from(origin.right) + right * gain) as f32,
                }
            }
        } else {
            frame
        };
        self.last = Some(output);
        output
    }
}

impl VoiceReader {
    /// Retire this voice. Drop the consumer later on the control thread.
    pub fn retire(&mut self) {
        self.shared.active.store(false, Ordering::Release);
    }

    pub fn source_frames(&self) -> u64 {
        self.frames
    }

    /// Bytes of this voice's mutable ring allocation.
    pub fn ring_capacity_bytes(&self) -> usize {
        self.ring_bytes
    }

    pub fn underrun_episodes(&self) -> u64 {
        self.episodes
    }

    pub fn generation(&self) -> u32 {
        self.generation
    }

    pub fn published_boundary(&self) -> i64 {
        self.shared.position.load(Ordering::SeqCst)
    }

    /// Count ring frames in the current generation. Diagnostic only, since
    /// this scans queued headers. Prepared PCM is accounted separately.
    pub fn buffered_frames(&mut self) -> u64 {
        let mut total = 0;
        let mut offset = 0;
        if let Some(segment) = self.head {
            if segment.generation == self.generation {
                total += segment.remaining;
            }
            offset = segment.bytes();
        }
        while let Some(segment) = self.peek_header(offset) {
            if segment.generation == self.generation {
                total += segment.remaining;
            }
            offset += SEGMENT_HEADER_BYTES + segment.bytes();
        }
        total as u64
    }

    /// Prepare a shared offset or loop window on the control thread, before
    /// handing the voice to the callback. Its full PCM is available to seeks
    /// in either direction, with the requested direction determining which
    /// side of the starting position the window covers.
    pub fn prepare_position(&mut self, position: u64, direction: Direction) -> io::Result<()> {
        if position >= self.frames {
            return Ok(());
        }
        let low = position.saturating_sub(BRACKET_BEHIND as u64);
        let high = (position + BRACKET_AHEAD as u64).min(self.frames - 1);
        let base = match direction {
            Direction::Forward => low,
            Direction::Reverse => (high + 1).saturating_sub(self.asset.head().len() as u64),
        };
        let index = self
            .windows
            .partition_point(|(start, _)| *start < base as i64);
        if self
            .windows
            .get(index)
            .is_some_and(|(start, _)| *start == base as i64)
        {
            return Ok(());
        }
        if let Some(window) = self.asset.prepare_window(base)? {
            self.windows.insert(index, (base as i64, window));
        }
        Ok(())
    }

    /// Seek or wrap to a new source position. Queued and in-flight PCM from
    /// earlier generations is discarded within the next block's shared budget.
    pub fn seek(&mut self, position: u64, direction: Direction) {
        self.generation = self.generation.wrapping_add(1);
        self.reversed = direction == Direction::Reverse;
        self.play_cursor = position.min(self.frames) as i64;
        self.shared
            .publish_seek(self.generation, self.retention_boundary(), direction);
        self.bracket = [None; 4];
        self.starving = false;
        if self.output.last.is_some() {
            self.output.start();
        }
    }

    fn retention_boundary(&self) -> i64 {
        if self.reversed {
            (self.play_cursor + BRACKET_AHEAD).min(self.frames as i64 - 1)
        } else {
            (self.play_cursor - BRACKET_BEHIND).max(0)
        }
    }

    /// Render one block at integer positions. The callback must keep the
    /// entire consumer alive until the control thread can reclaim it.
    pub fn fill(&mut self, out: &mut [StereoFrame]) -> FillReport {
        self.reset_budget();
        let prior_episodes = self.episodes;
        let mut report = FillReport::default();
        for output in out {
            let index = self.play_cursor;
            let source = self.in_source(index);
            let frame = source.then(|| self.sample(index)).flatten();
            *output = if source {
                report.valid += usize::from(frame.is_some());
                report.silent += usize::from(frame.is_none());
                self.render_frame(frame)
            } else {
                report.eof = true;
                report.silent += 1;
                self.intentional_silence();
                StereoFrame::ZERO
            };
            self.play_cursor = self
                .play_cursor
                .saturating_add(if self.reversed { -1 } else { 1 });
        }
        self.publish();
        report.episode = self.episodes != prior_episodes;
        report
    }

    /// Begin an interpolated render block and publish its initial position.
    /// Call once per block. Positions within a block must advance in the
    /// current direction. Use `seek` for discontinuous repositioning.
    pub fn advance_to(&mut self, play_pos: f64) {
        self.reset_budget();
        self.play_cursor = play_pos.floor().clamp(-1.0, self.frames as f64) as i64;
        self.publish();
    }

    /// Render one source position within the block started by `advance_to`.
    /// Integer positions use a direct read. Fractional brackets use zero
    /// outside the source and the shared playback Hermite interpolation.
    pub fn frame_at(&mut self, play_pos: f64) -> FrameStatus {
        if !play_pos.is_finite() || play_pos < 0.0 || play_pos as u64 >= self.frames {
            self.intentional_silence();
            return FrameStatus::OutOfRange;
        }
        let floor = play_pos.floor();
        let index = floor as i64;
        self.play_cursor = index;
        let t = (play_pos - floor) as f32;
        let frame = if t == 0.0 {
            self.bracket_sample(index)
        } else {
            self.interpolate(index, t)
        };
        let output = self.render_frame(frame);
        if frame.is_some() {
            FrameStatus::Valid(output)
        } else {
            FrameStatus::Unavailable(output)
        }
    }

    fn interpolate(&mut self, index: i64, t: f32) -> Option<StereoFrame> {
        let mut samples = [StereoFrame::ZERO; 4];
        for step in 0..4 {
            let offset = if self.reversed { 3 - step } else { step };
            samples[offset] = self.bracket_sample(index - 1 + offset as i64)?;
        }
        let [a, b, c, d] = samples;
        Some(hermite_frame(a, b, c, d, t))
    }

    fn bracket_sample(&mut self, index: i64) -> Option<StereoFrame> {
        if !self.in_source(index) {
            return Some(StereoFrame::ZERO);
        }
        let slot = (index as usize) % self.bracket.len();
        if let Some((at, frame)) = self.bracket[slot]
            && at == index
        {
            return Some(frame);
        }
        let frame = self.sample(index)?;
        self.bracket[slot] = Some((index, frame));
        Some(frame)
    }

    fn in_source(&self, index: i64) -> bool {
        index >= 0 && (index as u64) < self.frames
    }

    fn render_frame(&mut self, frame: Option<StereoFrame>) -> StereoFrame {
        let missing = frame.is_none();
        if missing != self.starving {
            self.output.start();
            self.episodes += u64::from(missing);
            self.starving = missing;
        }
        self.output.render(frame.unwrap_or(StereoFrame::ZERO))
    }

    fn intentional_silence(&mut self) {
        self.starving = false;
        self.output = Recovery {
            last: Some(StereoFrame::ZERO),
            blend: None,
        };
    }

    fn reset_budget(&mut self) {
        self.stale_segments = MAX_STALE_SEGMENTS_PER_BLOCK;
        self.reclaim_bytes = MAX_RECLAIM_BYTES_PER_BLOCK;
    }

    fn publish(&mut self) {
        let boundary = self.retention_boundary();
        self.shared.position.store(boundary, Ordering::SeqCst);
        self.reclaim_before(boundary, true);
    }

    fn sample(&mut self, index: i64) -> Option<StereoFrame> {
        let window_index = self.windows.partition_point(|(start, _)| *start <= index);
        if let Some((start, window)) = window_index
            .checked_sub(1)
            .and_then(|index| self.windows.get(index))
            && let Some(frame) = window.get((index - start) as usize)
        {
            return Some(*frame);
        }
        let segment = self.reclaim_before(index, false)?;
        let offset = self.distance(segment.start, index);
        if offset < 0 || offset >= segment.remaining as i64 {
            return None;
        }
        let mut bytes = [0; 8];
        ring_bytes(&mut self.consumer, offset as usize * 8, &mut bytes)
            .then(|| decode_frame(&bytes))
    }

    fn distance(&self, from: i64, to: i64) -> i64 {
        if self.reversed { from - to } else { to - from }
    }

    /// Retire stale and already played ring data in traversal order. Gaps
    /// are legal: while the consumer advances, the reader may skip expired
    /// frames and restart from the latest published boundary.
    fn reclaim_before(&mut self, index: i64, partial: bool) -> Option<Segment> {
        loop {
            let segment = self.sync_head()?;
            let obsolete = self.distance(segment.start, index);
            if obsolete <= 0 || (!partial && obsolete < segment.remaining as i64) {
                return Some(segment);
            }
            let take = (obsolete as usize)
                .min(segment.remaining)
                .min(self.reclaim_bytes / 8);
            if take == 0 || !self.commit(take * 8) {
                return Some(segment);
            }
            let direction = if self.reversed { -1 } else { 1 };
            self.head = (take < segment.remaining).then_some(Segment {
                start: segment.start + direction * take as i64,
                remaining: segment.remaining - take,
                ..segment
            });
        }
    }

    fn sync_head(&mut self) -> Option<Segment> {
        loop {
            if let Some(segment) = self.head {
                if segment.generation == self.generation {
                    return Some(segment);
                }
                if !self.discard_stale(segment.bytes()) {
                    return None;
                }
                self.head = None;
            } else {
                let segment = self.peek_header(0)?;
                if segment.generation != self.generation {
                    if !self.discard_stale(SEGMENT_HEADER_BYTES + segment.bytes()) {
                        return None;
                    }
                    continue;
                }
                if !self.commit(SEGMENT_HEADER_BYTES) {
                    return None;
                }
                self.head = Some(segment);
            }
        }
    }

    fn discard_stale(&mut self, bytes: usize) -> bool {
        if self.stale_segments == 0 || !self.commit(bytes) {
            return false;
        }
        self.stale_segments -= 1;
        true
    }

    fn commit(&mut self, bytes: usize) -> bool {
        if bytes > self.reclaim_bytes {
            return false;
        }
        let Ok(chunk) = self.consumer.read_chunk(bytes) else {
            return false;
        };
        chunk.commit_all();
        self.reclaim_bytes -= bytes;
        true
    }

    fn peek_header(&mut self, offset: usize) -> Option<Segment> {
        let mut header = [0; SEGMENT_HEADER_BYTES];
        if !ring_bytes(&mut self.consumer, offset, &mut header) {
            return None;
        }
        Some(Segment {
            generation: u32::from_le_bytes(header[0..4].try_into().expect("generation")),
            start: i64::from_le_bytes(header[4..12].try_into().expect("segment start")),
            remaining: u32::from_le_bytes(header[12..16].try_into().expect("frame count")) as usize,
        })
    }
}

fn hermite_frame(
    a: StereoFrame,
    b: StereoFrame,
    c: StereoFrame,
    d: StereoFrame,
    t: f32,
) -> StereoFrame {
    StereoFrame {
        left: hermite(a.left, b.left, c.left, d.left, t),
        right: hermite(a.right, b.right, c.right, d.right, t),
    }
}

/// One reader-thread voice entry.
struct VoiceSlot {
    shared: Arc<VoiceShared>,
    producer: VoiceProducer,
    reader: super::BlockingReader,
    frames: u64,
    fill: FillCursor,
}

#[derive(Debug)]
struct FillCursor {
    generation: u32,
    next: i64,
    failed: bool,
}

#[derive(Clone, Copy, Debug)]
struct ReadPlan {
    generation: u32,
    reverse: bool,
    start: u64,
    take: usize,
    coverage: i64,
}

impl FillCursor {
    fn plan(
        &mut self,
        (generation, position, reverse): (u32, i64, bool),
        frames: i64,
        horizon: i64,
        free_bytes: usize,
    ) -> Option<ReadPlan> {
        if generation != self.generation {
            self.generation = generation;
            self.next = position;
            self.failed = false;
        }
        if self.failed {
            return None;
        }
        // Catch up if playback advanced beyond all the PCM this voice
        // produced. The consumer permits gaps within a generation.
        self.next = if reverse {
            self.next.min(position)
        } else {
            self.next.max(position)
        };
        let (remaining, coverage) = if reverse {
            let floor = (position - horizon + 1).max(0);
            (self.next - floor + 1, position - self.next)
        } else {
            let ceiling = (position + horizon).min(frames);
            (ceiling - self.next, self.next - position)
        };
        if remaining <= 0 {
            return None;
        }
        let take = remaining.min(SEGMENT_FRAMES as i64) as usize;
        if free_bytes < SEGMENT_HEADER_BYTES + take * 8 {
            return None;
        }
        let start = if reverse {
            self.next - take as i64 + 1
        } else {
            self.next
        };
        Some(ReadPlan {
            generation,
            reverse,
            start: start as u64,
            take,
            coverage,
        })
    }
}

struct TransportInner {
    voices: Mutex<Vec<VoiceSlot>>,
    shutdown: AtomicBool,
    fill_frames: u64,
    ring_bytes: usize,
}

impl std::fmt::Debug for TransportInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let voices = self
            .voices
            .lock()
            .map(|voices| voices.len())
            .unwrap_or_default();
        f.debug_struct("TransportInner")
            .field("voices", &voices)
            .field("fill_frames", &self.fill_frames)
            .field("ring_bytes", &self.ring_bytes)
            .finish()
    }
}

/// Control-thread owner of the single reader thread and all voices.
#[derive(Debug)]
pub struct MediaTransport {
    inner: Arc<TransportInner>,
    handle: Option<JoinHandle<()>>,
}

impl MediaTransport {
    /// Start the transport for one session rate. Every voice ring holds at
    /// least [`RING_SECONDS`] of source frames plus one full segment of
    /// slack; the raw byte capacity is reported separately so memory can be
    /// audited.
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(1) as f64;
        let fill = (RING_SECONDS * rate).ceil() as u64;
        let headers = fill.div_ceil(SEGMENT_FRAMES as u64) as usize * SEGMENT_HEADER_BYTES;
        let slack = SEGMENT_HEADER_BYTES + SEGMENT_FRAMES * 8;
        let ring_bytes = fill as usize * 8 + headers + slack;
        let inner = Arc::new(TransportInner {
            voices: Mutex::new(Vec::new()),
            shutdown: AtomicBool::new(false),
            fill_frames: fill,
            ring_bytes,
        });
        let worker = Arc::clone(&inner);
        let handle = thread::Builder::new()
            .name("media-read-ahead".into())
            .spawn(move || reader_loop(worker))
            .expect("reader thread spawns");
        Self {
            inner,
            handle: Some(handle),
        }
    }

    /// Per-voice ring storage in bytes (the transport's mutable share).
    pub fn ring_storage_bytes(&self) -> usize {
        self.inner.ring_bytes
    }

    /// Source frames kept filled ahead of each voice's position.
    pub fn fill_frames(&self) -> u64 {
        self.inner.fill_frames
    }

    /// Create a voice for a streamed asset on the control thread. The voice
    /// keeps the immutable head and a direction-aware window for its offset.
    /// The worker takes the producer and blocking reader; the callback only
    /// reads the prepared PCM and ring.
    pub fn create_voice(
        &self,
        asset: &Arc<StreamedAsset>,
        start: u64,
        direction: Direction,
    ) -> io::Result<(VoiceControl, VoiceReader)> {
        let (control, mut voice, producer) = self.voice_parts(asset, start, direction);
        voice.windows.push((0, Arc::clone(asset.head())));
        let head_frames = asset.head().len() as u64;
        let needs_offset = match direction {
            Direction::Forward => start.saturating_sub(BRACKET_BEHIND as u64) > 0,
            Direction::Reverse => start.saturating_add(BRACKET_AHEAD as u64) >= head_frames,
        };
        if needs_offset {
            voice.prepare_position(start, direction)?;
        }
        let frames = voice.frames;
        let shared = Arc::clone(&voice.shared);
        let boundary = voice.retention_boundary();
        let slot = VoiceSlot {
            shared,
            producer,
            reader: asset.blocking_reader()?,
            frames,
            fill: FillCursor {
                generation: 0,
                next: boundary,
                failed: false,
            },
        };
        self.inner.voices.lock().map_err(poison)?.push(slot);
        Ok((control, voice))
    }

    /// Create a deterministic ring-only voice. Its caller supplies PCM and
    /// may attach any prepared window via `VoiceReader::prepare_position`.
    /// Never call from the audio thread.
    pub fn create_idle_voice(
        &self,
        asset: &Arc<StreamedAsset>,
        start: u64,
        direction: Direction,
    ) -> (VoiceControl, VoiceReader, VoiceProducer) {
        self.voice_parts(asset, start, direction)
    }

    fn voice_parts(
        &self,
        asset: &Arc<StreamedAsset>,
        start: u64,
        direction: Direction,
    ) -> (VoiceControl, VoiceReader, VoiceProducer) {
        let frames = asset.source_frame_count();
        let (producer, consumer) = RingBuffer::<u8>::new(self.inner.ring_bytes);
        let cursor = start.min(frames) as i64;
        let shared = VoiceShared::new(0, direction);
        // Correct the initial boundary for the actual cursor.
        let voice = VoiceReader {
            consumer,
            shared: Arc::clone(&shared),
            asset: Arc::clone(asset),
            windows: Vec::new(),
            frames,
            ring_bytes: self.inner.ring_bytes,
            generation: 0,
            reversed: direction == Direction::Reverse,
            play_cursor: cursor,
            head: None,
            stale_segments: 0,
            reclaim_bytes: 0,
            bracket: [None; 4],
            starving: false,
            episodes: 0,
            output: Recovery::default(),
        };
        let boundary = voice.retention_boundary();
        voice.shared.position.store(boundary, Ordering::SeqCst);
        let control = VoiceControl {
            shared: Arc::clone(&voice.shared),
        };
        let producer = VoiceProducer {
            producer,
            scratch: Vec::with_capacity(SEGMENT_HEADER_BYTES + SEGMENT_FRAMES * 8),
        };
        (control, voice, producer)
    }

    /// Stop the reader thread and join it. Control-thread only.
    pub fn shutdown(mut self) {
        self.stop_and_join();
    }

    fn stop_and_join(&mut self) {
        self.inner.shutdown.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MediaTransport {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

fn poison<T>(_: std::sync::PoisonError<T>) -> io::Error {
    io::Error::other("media transport registry poisoned")
}

/// The single reader thread: services the emptiest active voice first in its
/// playback direction, verifies before and after each read through the
/// blocking reader, and backs off when no ring needs data or a voice stops
/// making progress.
fn reader_loop(inner: Arc<TransportInner>) {
    let mut scratch = vec![StereoFrame::ZERO; SEGMENT_FRAMES];
    let mut rotation = 0;
    while !inner.shutdown.load(Ordering::Acquire) {
        let worked = match inner.voices.lock() {
            Ok(mut voices) => {
                voices.retain(|slot| slot.shared.active.load(Ordering::Acquire));
                service_voice(
                    &mut voices,
                    inner.fill_frames as i64,
                    &mut rotation,
                    &mut scratch,
                )
            }
            Err(_) => return,
        };
        if !worked {
            thread::sleep(IDLE_SLEEP);
        }
    }
}

fn service_voice(
    voices: &mut [VoiceSlot],
    horizon: i64,
    rotation: &mut usize,
    scratch: &mut [StereoFrame],
) -> bool {
    let count = voices.len();
    let mut best: Option<(usize, ReadPlan)> = None;
    for offset in 0..count {
        let index = (*rotation + offset) % count;
        let slot = &mut voices[index];
        let Some(request) = slot.shared.request() else {
            continue;
        };
        let Some(plan) = slot.fill.plan(
            request,
            slot.frames as i64,
            horizon,
            slot.producer.producer.slots(),
        ) else {
            continue;
        };
        if best.is_none_or(|(_, current)| plan.coverage < current.coverage) {
            best = Some((index, plan));
        }
    }
    let Some((index, plan)) = best else {
        return false;
    };
    *rotation = (index + 1) % count;
    let slot = &mut voices[index];
    let scratch = &mut scratch[..plan.take];
    let count = match slot.reader.read_at(plan.start, scratch) {
        Ok(count) if count == plan.take => count,
        _ => {
            slot.fill.failed = true;
            return true;
        }
    };
    // A seek could start during the read or just after this check. Reject
    // observed invalidation here and rely on the consumer's tag in the
    // latter case. Position can advance without changing the generation.
    if !slot
        .shared
        .request()
        .is_some_and(|(generation, _, reverse)| {
            generation == plan.generation && reverse == plan.reverse
        })
    {
        return true;
    }
    let start = if plan.reverse {
        scratch.reverse();
        plan.start as i64 + count as i64 - 1
    } else {
        plan.start as i64
    };
    if slot.producer.push_segment(plan.generation, start, scratch) {
        slot.fill.next = start
            + if plan.reverse {
                -(count as i64)
            } else {
                count as i64
            };
    }
    true
}

/// Immutable RAM sampling of a loop seam: frames just before a loop start
/// (the previous iteration's tail) and the post-wrap frames after it, read
/// from one shared prepared window. Sampling never disturbs a voice cursor,
/// so seam partners of simultaneously rendered sources are safe.
#[derive(Debug)]
pub struct SeamReader {
    window: Arc<super::SampleWindow>,
    base: i64,
    covered: i64,
    frames: u64,
}

impl SeamReader {
    /// Prepare seam coverage for `lookback_frames` before `loop_start` plus
    /// interpolation margin, backed by the asset's shared prepared window.
    /// Fails when the look-back extends past the two-second window. Call from
    /// the control thread; it may read the cache.
    pub fn new(
        asset: &Arc<StreamedAsset>,
        loop_start: u64,
        lookback_frames: u64,
    ) -> io::Result<Self> {
        let frames = asset.source_frame_count();
        let lookback = lookback_frames.max(1);
        let base = loop_start
            .saturating_sub(lookback)
            .saturating_sub(BRACKET_BEHIND as u64);
        let window = asset
            .prepare_window(base)?
            .ok_or_else(|| io::Error::other("seam window starts at the end of the source"))?;
        let span = window.len() as u64;
        if span < lookback + (BRACKET_BEHIND + BRACKET_AHEAD) as u64 {
            return Err(io::Error::other(
                "seam look-back exceeds the two-second window",
            ));
        }
        Ok(Self {
            window,
            base: base as i64,
            covered: span as i64,
            frames,
        })
    }

    /// Sample one source frame. Out-of-range positions are intentional
    /// silence; in-range positions outside the prepared window are
    /// unavailable rather than wrong data.
    pub fn sample(&self, position: f64) -> (StereoFrame, SeamStatus) {
        if !position.is_finite() || position < 0.0 || position as u64 >= self.frames {
            return (StereoFrame::ZERO, SeamStatus::OutOfRange);
        }
        let floor = position.floor();
        let fraction = (position - floor) as f32;
        let index = floor as i64;
        let at = |frame: i64| {
            if frame < 0 || frame as u64 >= self.frames {
                Some(StereoFrame::ZERO)
            } else {
                let offset = usize::try_from(frame - self.base).ok()?;
                self.window.get(offset).copied()
            }
        };
        let sampled = if fraction == 0.0 {
            at(index)
        } else {
            at(index - 1)
                .zip(at(index))
                .zip(at(index + 1).zip(at(index + 2)))
                .map(|((a, b), (c, d))| hermite_frame(a, b, c, d, fraction))
        };
        sampled.map_or((StereoFrame::ZERO, SeamStatus::Unavailable), |frame| {
            (frame, SeamStatus::Valid)
        })
    }

    /// First source frame covered by the prepared window.
    pub fn base(&self) -> i64 {
        self.base
    }

    /// Frames covered by the prepared window.
    pub fn covered_frames(&self) -> u64 {
        self.covered.max(0) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seek_snapshot_rejects_partially_published_direction_change() {
        let shared = VoiceShared::new(102, Direction::Forward);
        assert_eq!(shared.request(), Some((0, 102, false)));
        // Forward at 103 and reverse at 100 use the same boundary. A
        // position check alone cannot distinguish the two requests.
        shared.sequence.store(1, Ordering::SeqCst);
        assert_eq!(shared.request(), None);
        shared.position.store(102, Ordering::SeqCst);
        assert_eq!(shared.request(), None);
        shared.direction.store(1, Ordering::SeqCst);
        assert_eq!(shared.request(), None);
        shared.sequence.store(2, Ordering::SeqCst);
        assert_eq!(shared.request(), Some((1, 102, true)));
        shared.publish_seek(2, 1_000, Direction::Forward);
        assert_eq!(shared.request(), Some((2, 1_000, false)));
    }

    #[test]
    fn reader_plans_skip_ineligible_voices_and_rearm_failed_reads_on_seek() {
        let mut fill = FillCursor {
            generation: 0,
            next: 0,
            failed: false,
        };
        let free = SEGMENT_HEADER_BYTES + SEGMENT_FRAMES * 8;
        let first = fill.plan((0, 0, false), 64_000, 16_000, free).unwrap();
        assert_eq!(
            (first.start, first.take, first.coverage),
            (0, SEGMENT_FRAMES, 0)
        );
        fill.next = first.take as i64;
        assert!(fill.plan((0, 0, false), 64_000, 16_000, 0).is_none());
        let next = fill.plan((0, 0, false), 64_000, 16_000, free).unwrap();
        assert_eq!(
            (next.start, next.coverage),
            (SEGMENT_FRAMES as u64, SEGMENT_FRAMES as i64)
        );
        fill.next = 16_000;
        assert!(fill.plan((0, 0, false), 16_000, 20_000, free).is_none());
        fill.failed = true;
        assert!(fill.plan((0, 1_000, false), 64_000, 16_000, free).is_none());
        let reverse = fill.plan((1, 7_000, true), 64_000, 16_000, free).unwrap();
        assert_eq!(
            (reverse.start, reverse.take, reverse.coverage),
            (0, 7_001, 0)
        );
        fill.next = -1;
        assert!(fill.plan((1, 6_000, true), 64_000, 16_000, free).is_none());
    }
}
