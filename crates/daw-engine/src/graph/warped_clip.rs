// SPDX-License-Identifier: GPL-3.0-or-later
//! Non-destructive time-stretch / pitch-shift clip voice (brief 240).
//!
//! The expensive algorithm never runs on the audio callback. A small shared
//! pool of worker threads owns the [`GridStretcher`] state of every live warped
//! voice and renders each clip, in timeline order, into a ring indexed by
//! clip-relative output frame. The callback only reads that ring (a few atomic
//! loads per frame) and publishes how far it has played so the workers know how
//! far ahead to run.
//!
//! * **Bounded resources**: at most [`MAX_WARPED_VOICES`] voices live at once
//!   (construction fails beyond that) and at most [`POOL_THREADS`] worker
//!   threads exist, started on the first voice. Idle workers block on a
//!   condition variable: with no voices they sleep indefinitely, and with only
//!   caught-up voices they wake every [`IDLE_WAIT`] to check for playback.
//!   Registration wakes them from the control thread; the callback never
//!   signals anything.
//! * **Seek / loop wrap / restart**: the callback bumps a generation and posts
//!   the new clip-relative position. Until the worker has primed there (pre-roll
//!   plus discarding the start-up part, off the callback) the voice outputs
//!   silence rather than stale audio. An Arrangement seek during playback
//!   waits up to 100 ms for the voices at its target (see [`seek`]); any other
//!   unprepared jump has a short dropout. Offline rendering waits instead.
//! * **Adapter resets**: when the algorithm reports a reset (non-finite or
//!   runaway output), the worker restarts it at the source position the
//!   algorithm reports and does not publish the damaged chunk. That is a
//!   dropout, like a jump.
//! * **Export start convention**: [`WarpMode::Offline`] always starts the voice
//!   at the clip's first frame, whatever the playhead. A jump during export is
//!   honoured, and gives the same bits as a voice created at that position.
//! * **Determinism**: the worker's output for a given start position and
//!   parameters is a pure function of the source (see `GridStretcher`), so an
//!   offline render never depends on thread timing.
//! * **Sources**: the worker reads source PCM through [`WarpFrames`], either a
//!   resident buffer or a streamed media cache (positional, checksummed reads
//!   through a [`BlockingReader`] window, on the worker thread only). Both hand
//!   the algorithm the same frames, so a streamed clip renders the same bits
//!   as the same file held resident. A failed streamed read fails the voice
//!   (silence in realtime, an error in export), never unwarped audio.
//! * **Not supported yet**: reversed playback and loop-seam crossfades (the
//!   seam partner is silent). Loop wrap still plays a short silent priming gap
//!   (see the slice-4 handoff).
//!
//! Construction allocates and takes locks; build and drop on the control
//! thread. Dropping never blocks on a worker.

use std::{
    io,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};

use daw_stretch::GridStretcher;

use super::{LaneClipPlacement, StereoFrame};
use crate::media::{AssetId, BlockingReader, StreamedAsset};

mod seek;

/// Frames a streamed source window holds (256 KiB per voice).
const STREAM_WINDOW: usize = 1 << 15;
/// Frames kept before a request when a streamed window is refilled, so the
/// algorithm's overlapping analysis reads stay inside one window.
const STREAM_BACKTRACK: u64 = 1 << 12;

/// Ring length in clip-relative output frames (power of two).
const RING_FRAMES: usize = 1 << 15;
/// How far ahead of the callback the workers keep the ring filled.
const LEAD_FRAMES: u64 = 8192;
/// Frames a worker renders per step.
const CHUNK: usize = 256;
/// Slack kept between the writer and the slot the callback may still read.
const MARGIN: u64 = 1024;
/// The callback republishes its position at least this often (and per block).
const PUBLISH_EVERY: u64 = 64;
/// Output frames a seam buffer holds: the window a jump to a prepared target
/// can play from while the main ring restarts behind it.
const SEAM_FRAMES: usize = LEAD_FRAMES as usize;
/// Most warped voices alive at once; construction fails beyond this.
pub const MAX_WARPED_VOICES: usize = 16;
/// Worker threads shared by all warped voices.
const POOL_THREADS: usize = 2;
/// Consecutive adapter resets without a published chunk before a voice gives
/// up and plays silence (runaway input would otherwise reset forever).
const MAX_RESET_RESTARTS: u32 = 3;
/// A map speed deviating from the primed speed by more than this ratio
/// re-primes the stretcher at the knot (the start-up latency depends on speed).
const KNOT_RATIO: f64 = 0.05;
/// Equal-power crossfade length from the old stream into the re-primed one.
/// 128 (two quanta) measured the lowest tone dip; 256 gave 0.76 dB at 1x to 2x.
/// A multiple of the stretcher quantum; keyed to absolute output frames.
const KNOT_FADE: u64 = 128;
/// How long an idle worker sleeps while some voice is caught up.
const IDLE_WAIT: Duration = Duration::from_millis(5);
const GENERATION_SHIFT: u32 = 48;
const POSITION_MASK: u64 = (1 << GENERATION_SHIFT) - 1;

/// Every live voice, read by the workers and written by the control thread.
static LIVE: Mutex<Vec<Arc<Job>>> = Mutex::new(Vec::new());
/// Wakes idle workers when a voice registers.
static WAKE: Condvar = Condvar::new();
/// Worker threads spawned so far (the pool grows to `POOL_THREADS`, once).
static THREADS: Mutex<usize> = Mutex::new(0);

#[cfg(feature = "test-gates")]
thread_local! {
    static TEST_WARP_VOICES: std::cell::RefCell<
        Vec<(std::sync::Weak<Shared>, u64)>,
    > = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(feature = "test-gates")]
pub(crate) fn test_clear_voice_registry() {
    TEST_WARP_VOICES.with(|registry| registry.borrow_mut().clear());
}

/// Wait until every warped voice created on this thread has published at
/// least `frames` frames ahead of the callback position (clamped to clip
/// length). Test-only: removes host-load timing flakes from realtime parity
/// tests while still rendering through the normal realtime callback path.
#[cfg(feature = "test-gates")]
pub(crate) fn test_wait_voices_ahead(frames: u64, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let voices: Vec<(Arc<Shared>, u64)> = TEST_WARP_VOICES.with(|registry| {
            let mut registry = registry.borrow_mut();
            registry.retain(|(weak, _)| weak.strong_count() > 0);
            registry
                .iter()
                .filter_map(|(weak, length)| weak.upgrade().map(|shared| (shared, *length)))
                .collect()
        });
        let ready = voices.iter().all(|(shared, length)| {
            if shared.stop.load(Ordering::Acquire) || shared.failed.load(Ordering::Acquire) {
                return true;
            }
            let request = shared.request.load(Ordering::Acquire);
            let generation = request >> GENERATION_SHIFT;
            let consumed = shared.consumed.load(Ordering::Acquire) & POSITION_MASK;
            let produced = shared.produced.load(Ordering::Acquire);
            let target = consumed.saturating_add(frames).min(*length);
            produced >> GENERATION_SHIFT == generation && (produced & POSITION_MASK) >= target
        });
        if ready {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// How a warped clip is rendered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WarpMode {
    /// Never wait: an unprimed or late ring plays silence and is counted.
    Realtime,
    /// Wait for the worker so the result never depends on timing (export).
    Offline,
}

/// Saved-format parameters of one warped clip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WarpParams {
    /// Source frames consumed per output frame (2 = twice as fast). Clamped by
    /// the adapter to `MIN_SPEED..=MAX_SPEED`.
    pub speed: f64,
    /// Pitch shift in semitones, independent of `speed`.
    pub semitones: f32,
    /// Selects the 20 ms Signalsmith interval for pitch-shifted audio.
    pub accurate_pitch: bool,
    /// Seed of the phase randomisation beyond a 2x slow-down; must be a pure
    /// function of saved project data.
    pub seed: u32,
    /// Tonality limit in Hz: content above it is not pitch-shifted, which
    /// gives the textured sound of Texture clips. 0 shifts everything (Tonal).
    pub tonality_hz: f32,
}

/// A precompiled, clip-local output-frame to absolute source-frame map. The UI
/// compiles musical ticks through the project's tempo map on the control
/// thread; this immutable schedule is safe for the worker to evaluate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WarpMapPoint {
    pub output_frame: u64,
    pub source_frame: u64,
}

/// Highest source speed qualified for a piecewise warp map.
pub const MAX_WARP_SPEED: f64 = daw_stretch::MAX_SPEED;

#[derive(Clone, Debug)]
pub struct WarpPlaybackMap {
    anchors: Arc<[WarpMapPoint]>,
    points: Arc<[WarpMapPoint]>,
}

impl WarpPlaybackMap {
    /// Refuses unsupported segment speeds without changing source anchors.
    pub fn new(points: Vec<WarpMapPoint>) -> io::Result<Self> {
        if points.len() < 2 || points[0].output_frame != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "warp schedule needs clip endpoints",
            ));
        }
        for pair in points.windows(2) {
            if pair[0].output_frame >= pair[1].output_frame
                || pair[0].source_frame >= pair[1].source_frame
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "warp schedule anchors must increase strictly",
                ));
            }
            let speed = (pair[1].source_frame - pair[0].source_frame) as f64
                / (pair[1].output_frame - pair[0].output_frame) as f64;
            if !speed.is_finite() || !(daw_stretch::MIN_SPEED..=MAX_WARP_SPEED).contains(&speed) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "warp schedule speed is outside the supported range",
                ));
            }
        }
        Ok(Self {
            anchors: Arc::from([]),
            points: points.into(),
        })
    }

    /// Identify saved musical anchors among the denser tempo interpolation points.
    pub fn with_authored_anchors(mut self, frames: &[u64]) -> io::Result<Self> {
        if frames.windows(2).any(|p| p[0] >= p[1]) {
            return Err(io::Error::other("authored anchors must increase"));
        }
        let mut anchors = Vec::with_capacity(frames.len());
        for frame in frames {
            let i = self
                .points
                .binary_search_by_key(frame, |p| p.output_frame)
                .map_err(|_| io::Error::other("authored anchor missing from warp schedule"))?;
            anchors.push(self.points[i]);
        }
        self.anchors = anchors.into();
        Ok(self)
    }

    pub fn end_frame(&self) -> u64 {
        self.points.last().map_or(0, |point| point.output_frame)
    }

    pub fn points(&self) -> &[WarpMapPoint] {
        &self.points
    }

    fn source_at(&self, output_frame: i128) -> f64 {
        let value = output_frame as f64;
        let end = self
            .points
            .partition_point(|p| i128::from(p.output_frame) < output_frame)
            .clamp(1, self.points.len() - 1);
        let (a, b) = (&self.points[end - 1], &self.points[end]);
        let span = (b.output_frame - a.output_frame) as f64;
        a.source_frame as f64
            + (value - a.output_frame as f64) * (b.source_frame - a.source_frame) as f64 / span
    }

    fn speed_for_quantum(&self, output_frame: i128) -> f64 {
        (self.source_at(output_frame + daw_stretch::QUANTUM as i128) - self.source_at(output_frame))
            / daw_stretch::QUANTUM as f64
    }
}

fn pack(generation: u64, position: u64) -> u64 {
    ((generation & 0xFFFF) << GENERATION_SHIFT) | (position & POSITION_MASK)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// State the audio callback shares with a voice's worker. Atomics only.
struct Shared {
    ring: Box<[AtomicU64]>,
    /// `generation << 48 | next unwritten clip-relative frame`.
    produced: AtomicU64,
    /// `generation << 48 | clip-relative frame to (re)start at`.
    request: AtomicU64,
    /// Clip-relative frame the callback has reached.
    consumed: AtomicU64,
    stop: AtomicBool,
    /// Set when the algorithm could not be (re)started; the voice then plays
    /// silence instead of waiting forever.
    failed: AtomicBool,
    underruns: Arc<AtomicU32>,
    /// Seam buffer: output of a standby algorithm started at a prepared jump
    /// target, slot `i` holding clip-relative frame `target + i`.
    seam_ring: Box<[AtomicU64]>,
    /// `generation << 48 | target`, written by the control thread.
    seam_request: AtomicU64,
    /// `generation << 48 | frames ready`, written by the worker. Zero frames
    /// means not ready.
    seam_ready: AtomicU64,
    /// Frames the current seam request wants, stored before the request.
    seam_frames: AtomicU64,
}

struct Geometry {
    source_offset: u64,
    length: u64,
    params: WarpParams,
    map: Option<Arc<WarpPlaybackMap>>,
}

/// Isolated percussive onsets can be positioned directly. Sending the same
/// onset through the spectral windows would produce a second, smeared attack.
struct Attack {
    source: usize,
    output: u64,
    length: usize,
    /// The attack's source PCM, copied at construction so the worker never
    /// re-reads it from the source.
    pcm: Box<[StereoFrame]>,
}

/// Source PCM as the warp worker reads it. Worker thread (and construction on
/// the control thread) only; never called from the audio callback.
trait WarpFrames: Send {
    /// Source length in frames.
    fn frame_count(&self) -> u64;
    /// Writes frames from `start` into the two channel slices. Frames past the
    /// end of the source are left untouched.
    fn read(&mut self, start: u64, out: &mut [&mut [f32]]);
    /// Copies frames from `start` into `out`; returns how many were copied.
    fn read_frames(&mut self, start: u64, out: &mut [StereoFrame]) -> usize;
    /// True once a read could not be served (the voice must then fail).
    fn failed(&self) -> bool {
        false
    }
}

impl WarpFrames for Arc<[StereoFrame]> {
    fn frame_count(&self) -> u64 {
        self.len() as u64
    }

    fn read(&mut self, start: u64, out: &mut [&mut [f32]]) {
        read_source(self, start, out);
    }

    fn read_frames(&mut self, start: u64, out: &mut [StereoFrame]) -> usize {
        let Ok(start) = usize::try_from(start) else {
            return 0;
        };
        let available = self.get(start..).unwrap_or(&[]);
        let count = available.len().min(out.len());
        out[..count].copy_from_slice(&available[..count]);
        count
    }
}

/// A streamed media cache read through one reusable decode window.
struct StreamedFrames {
    reader: BlockingReader,
    frames: u64,
    window: Box<[StereoFrame]>,
    start: u64,
    len: usize,
    failed: bool,
}

impl StreamedFrames {
    fn new(asset: &StreamedAsset) -> io::Result<Self> {
        Ok(Self {
            reader: asset.blocking_reader()?,
            frames: asset.source_frame_count(),
            window: vec![StereoFrame::ZERO; STREAM_WINDOW].into_boxed_slice(),
            start: 0,
            len: 0,
            failed: false,
        })
    }

    /// Calls `copy(done, window_frames)` for each covered piece of
    /// `[start, start + count)`, refilling the window as needed.
    fn each(&mut self, start: u64, count: usize, mut copy: impl FnMut(usize, &[StereoFrame])) {
        let count = self.frames.saturating_sub(start).min(count as u64) as usize;
        let mut done = 0;
        while done < count && !self.failed {
            let at = start + done as u64;
            if at < self.start || at - self.start >= self.len as u64 {
                let from = at.saturating_sub(STREAM_BACKTRACK);
                match self.reader.read_at(from, &mut self.window) {
                    Ok(len) if from + len as u64 > at => {
                        self.start = from;
                        self.len = len;
                    }
                    // A failed or short read is permanent for this voice: no
                    // retry in this slice. The voice stays failed (silent in
                    // realtime, an export error) until the graph is rebuilt.
                    _ => {
                        self.failed = true;
                        self.len = 0;
                        return;
                    }
                }
            }
            let offset = (at - self.start) as usize;
            let n = (count - done).min(self.len - offset);
            copy(done, &self.window[offset..offset + n]);
            done += n;
        }
    }
}

impl WarpFrames for StreamedFrames {
    fn frame_count(&self) -> u64 {
        self.frames
    }

    fn read(&mut self, start: u64, out: &mut [&mut [f32]]) {
        let count = out[0].len();
        let [left, right] = out else {
            return;
        };
        self.each(start, count, |done, frames| {
            for (i, frame) in frames.iter().enumerate() {
                left[done + i] = frame.left;
                right[done + i] = frame.right;
            }
        });
    }

    fn read_frames(&mut self, start: u64, out: &mut [StereoFrame]) -> usize {
        let mut copied = 0;
        self.each(start, out.len(), |done, frames| {
            out[done..done + frames.len()].copy_from_slice(frames);
            copied = done + frames.len();
        });
        if self.failed { 0 } else { copied }
    }

    fn failed(&self) -> bool {
        self.failed
    }
}

/// Identity of a warp voice's source, for graph state keys.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) enum WarpSourceKey {
    Resident(usize),
    Streamed(AssetId),
}

struct WarpSource {
    pcm: Box<dyn WarpFrames>,
    attacks: Vec<Attack>,
}

impl WarpSource {
    fn new(
        mut pcm: Box<dyn WarpFrames>,
        map: Option<&WarpPlaybackMap>,
        rate: u32,
    ) -> io::Result<Self> {
        let mut attacks = Vec::new();
        if let Some(map) = map {
            let quiet = |f: &StereoFrame| f.left.abs().max(f.right.abs()) <= 1e-6;
            // Keep the tonal path for sustained sounds. A direct attack must
            // begin after silence and return to silence within ten milliseconds.
            let guard = (rate as usize / 1000).max(1);
            let limit = guard * 10;
            let total = pcm.frame_count();
            let mut window = vec![StereoFrame::ZERO; guard + limit + guard];
            for pair in map.anchors.windows(2) {
                let point = pair[0];
                let Ok(start) = usize::try_from(point.source_frame) else {
                    continue;
                };
                if point.source_frame >= total {
                    continue;
                }
                let first = start.saturating_sub(guard);
                let stop = usize::try_from(total)
                    .unwrap_or(usize::MAX)
                    .min(start.saturating_add(limit + guard));
                let frames = &mut window[..stop - first];
                if pcm.read_frames(first as u64, frames) != frames.len() || pcm.failed() {
                    return Err(io::Error::other("could not read warp source attacks"));
                }
                let at = start - first;
                if quiet(&frames[at]) || !frames[..at].iter().all(quiet) {
                    continue;
                }
                let Some(length) = frames[at..]
                    .windows(guard)
                    .position(|w| w.iter().all(quiet))
                else {
                    continue;
                };
                if frames[at..at + length]
                    .iter()
                    .any(|f| !(f.left.abs() <= 1.0 && f.right.abs() <= 1.0))
                    || length > limit
                    || length as u64 > pair[1].source_frame - point.source_frame
                    || length as u64 > pair[1].output_frame - point.output_frame
                {
                    continue;
                }
                attacks.push(Attack {
                    source: start,
                    output: point.output_frame,
                    length,
                    pcm: frames[at..at + length].into(),
                });
            }
        }
        Ok(Self { pcm, attacks })
    }

    fn failed(&self) -> bool {
        self.pcm.failed()
    }

    fn read(&mut self, start: u64, out: &mut [&mut [f32]]) {
        self.pcm.read(start, out);
        let end = start.saturating_add(out[0].len() as u64);
        let first = self
            .attacks
            .partition_point(|a| (a.source + a.length) as u64 <= start);
        for attack in self.attacks[first..]
            .iter()
            .take_while(|a| (a.source as u64) < end)
        {
            let from = (attack.source as u64).saturating_sub(start) as usize;
            let to = ((attack.source + attack.length) as u64).min(end) - start;
            for channel in out.iter_mut() {
                channel[from..to as usize].fill(0.0);
            }
        }
    }

    fn mix_attacks(&self, start: u64, left: &mut [f32], right: &mut [f32]) {
        let end = start.saturating_add(left.len() as u64);
        let first = self
            .attacks
            .partition_point(|a| a.output + a.length as u64 <= start);
        for a in self.attacks[first..].iter().take_while(|a| a.output < end) {
            for frame in start.max(a.output)..end.min(a.output + a.length as u64) {
                let input = a.pcm[(frame - a.output) as usize];
                let i = (frame - start) as usize;
                left[i] += input.left;
                right[i] += input.right;
            }
        }
    }
}

/// Worker-owned rendering state, behind the job's mutex.
/// A crossfade in progress: the standby stretcher's next scheduled quantum
/// and the speed it was primed at.
#[derive(Clone, Copy)]
struct Fade {
    knot: u64,
    quantum: i128,
    speed: f64,
    resets: u32,
}

enum MappedRender {
    Complete,
    Reset,
    Failed,
}

struct Work {
    adapter: GridStretcher,
    source: WarpSource,
    geometry: Geometry,
    /// Output frames discarded after each (re)start.
    skip: usize,
    /// Adapter reset count seen at the last (re)start.
    resets: u32,
    /// Resets since the last chunk was published.
    reset_streak: u32,
    /// Standby algorithm for the seam buffer (own state, same seed).
    seam_adapter: GridStretcher,
    /// Seam request generation already handled.
    seam_generation: u64,
    /// Set while `seam_adapter` can carry on from the end of the seam buffer.
    seam_stream: Option<seek::SeamStream>,
    /// Last request handled.
    current: u64,
    generation: u64,
    /// Next clip-relative frame to render.
    write: u64,
    /// Output frame at which the next scheduled adapter quantum begins.
    scheduled_quantum_output: i128,
    /// Map speed the current stream was primed at.
    primed_speed: f64,
    /// Active crossfade into the re-primed stream held in `seam_adapter`.
    fade: Option<Fade>,
    fade_old: [Vec<f32>; 2],
    fade_new: [Vec<f32>; 2],
    /// Discarded start-up output of a standby prime; never published.
    prime_scratch: [Vec<f32>; 2],
    failed: bool,
    left: Vec<f32>,
    right: Vec<f32>,
}

/// One live voice as seen by the pool.
struct Job {
    shared: Arc<Shared>,
    work: Mutex<Work>,
    /// Chunks rendered; used to show that idle voices cost nothing.
    renders: AtomicU64,
}

/// One prepared, warped Arrangement voice.
pub struct WarpedLaneClip {
    pub(super) placement: LaneClipPlacement,
    /// Identity of the source (for graph state keys).
    pub(super) source_id: WarpSourceKey,
    params: WarpParams,
    mode: WarpMode,
    map_points: Option<Arc<WarpPlaybackMap>>,
    job: Arc<Job>,
    generation: u64,
    expected_position: u64,
    published: u64,
    last_block: Option<u64>,
    /// Control-thread generation counter for seam requests.
    seam_generation: u64,
    /// `(generation, target)` while a jump plays from the seam buffer.
    seam_window: Option<(u64, u64)>,
    seam_use: seek::SeamUse,
    /// The loop entry to prepare whenever no seek needs the seam buffer.
    loop_target: Option<u64>,
}

impl WarpedLaneClip {
    pub(super) fn is_shared(&self) -> bool {
        use crate::process::is_shared;
        // `work` stays on the app's stretch workers. The engine reads the
        // published rings, map and counters, never the source file or DSP.
        let output = &self.job.shared;
        is_shared(self)
            && is_shared(Arc::as_ptr(&self.job))
            && is_shared(Arc::as_ptr(output))
            && super::shared::shared_slice(&output.ring)
            && super::shared::shared_slice(&output.seam_ring)
            && is_shared(Arc::as_ptr(&output.underruns))
            && self.map_points.as_ref().is_none_or(|map| {
                is_shared(Arc::as_ptr(map))
                    && is_shared(Arc::as_ptr(&map.points))
                    && is_shared(Arc::as_ptr(&map.anchors))
            })
    }
}

impl std::fmt::Debug for WarpedLaneClip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WarpedLaneClip")
            .field("placement", &self.placement)
            .field("params", &self.params)
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

impl WarpedLaneClip {
    /// Builds the voice and starts priming. [`WarpMode::Realtime`] primes at
    /// `playhead` (or the clip start if the playhead is elsewhere);
    /// [`WarpMode::Offline`] always starts at the clip start (the export
    /// convention). Control thread only: allocates, locks and may spawn.
    pub fn new(
        placement: LaneClipPlacement,
        source: Arc<[StereoFrame]>,
        sample_rate: u32,
        params: WarpParams,
        mode: WarpMode,
        playhead: u64,
    ) -> io::Result<Self> {
        let playhead = match mode {
            WarpMode::Realtime => playhead,
            WarpMode::Offline => placement.start_frame,
        };
        let key = WarpSourceKey::Resident(source.as_ptr() as usize);
        Self::build(
            placement,
            Box::new(source),
            key,
            sample_rate,
            params,
            mode,
            playhead,
            None,
        )
    }

    /// Builds a voice using the same precompiled piecewise source/timeline map
    /// for realtime playback and offline export.
    pub fn new_mapped(
        placement: LaneClipPlacement,
        source: Arc<[StereoFrame]>,
        sample_rate: u32,
        params: WarpParams,
        mode: WarpMode,
        playhead: u64,
        map: Arc<WarpPlaybackMap>,
    ) -> io::Result<Self> {
        if map.end_frame() != placement.end_frame.saturating_sub(placement.start_frame) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "warp schedule endpoint must match the clip duration",
            ));
        }
        let playhead = match mode {
            WarpMode::Realtime => playhead,
            WarpMode::Offline => placement.start_frame,
        };
        let key = WarpSourceKey::Resident(source.as_ptr() as usize);
        Self::build(
            placement,
            Box::new(source),
            key,
            sample_rate,
            params,
            mode,
            playhead,
            Some(map),
        )
    }

    /// Builds a voice that reads a streamed media cache instead of resident
    /// PCM. Same timeline, pre-roll, seek and export rules (and the same bits)
    /// as [`WarpedLaneClip::new`] / [`WarpedLaneClip::new_mapped`] over the
    /// same frames. Control thread only.
    #[allow(clippy::too_many_arguments)]
    pub fn new_streamed(
        placement: LaneClipPlacement,
        asset: &StreamedAsset,
        sample_rate: u32,
        params: WarpParams,
        mode: WarpMode,
        playhead: u64,
        map: Option<Arc<WarpPlaybackMap>>,
    ) -> io::Result<Self> {
        if map.as_ref().is_some_and(|map| {
            map.end_frame() != placement.end_frame.saturating_sub(placement.start_frame)
        }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "warp schedule endpoint must match the clip duration",
            ));
        }
        let playhead = match mode {
            WarpMode::Realtime => playhead,
            WarpMode::Offline => placement.start_frame,
        };
        Self::build(
            placement,
            Box::new(StreamedFrames::new(asset)?),
            WarpSourceKey::Streamed(asset.id),
            sample_rate,
            params,
            mode,
            playhead,
            map,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        placement: LaneClipPlacement,
        source: Box<dyn WarpFrames>,
        source_id: WarpSourceKey,
        sample_rate: u32,
        params: WarpParams,
        mode: WarpMode,
        playhead: u64,
        map: Option<Arc<WarpPlaybackMap>>,
    ) -> io::Result<Self> {
        let _shared = crate::process::shared_scope();
        if placement.play.reversed || placement.play.rate != 1.0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "warped clips carry their speed in WarpParams, not ClipPlayback",
            ));
        }
        let length = placement.end_frame.saturating_sub(placement.start_frame);
        let make_adapter = || {
            let preset =
                if params.accurate_pitch && params.semitones.is_finite() && params.semitones != 0.0
                {
                    daw_stretch::Preset::PitchAccurate
                } else {
                    daw_stretch::Preset::DefaultSplit
                };
            let mut adapter = GridStretcher::with_preset(2, sample_rate, params.seed, preset)
                .map_err(|error| io::Error::other(error.to_string()))?;
            adapter.set_tonality_hz(params.tonality_hz);
            Ok::<_, io::Error>(adapter)
        };
        let adapter = make_adapter()?;
        let seam_adapter = make_adapter()?;
        let initial_speed = map
            .as_ref()
            .map_or(params.speed, |map| map.speed_for_quantum(0));
        let skip = compensation_frames(&adapter, initial_speed);
        let (expected_position, first) = match playhead.checked_sub(placement.start_frame) {
            Some(relative) if relative < length => (playhead, relative),
            _ => (placement.start_frame, 0),
        };
        let shared = Arc::new(Shared {
            ring: (0..RING_FRAMES).map(|_| AtomicU64::new(0)).collect(),
            produced: AtomicU64::new(pack(0, 0)),
            request: AtomicU64::new(pack(1, first)),
            consumed: AtomicU64::new(first),
            stop: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            underruns: Arc::new(AtomicU32::new(0)),
            seam_ring: (0..SEAM_FRAMES).map(|_| AtomicU64::new(0)).collect(),
            seam_request: AtomicU64::new(0),
            seam_ready: AtomicU64::new(0),
            seam_frames: AtomicU64::new(SEAM_FRAMES as u64),
        });
        #[cfg(feature = "test-gates")]
        crate::media::test_gates::register_warp_underruns(Arc::clone(&shared.underruns));
        #[cfg(feature = "test-gates")]
        TEST_WARP_VOICES.with(|registry| {
            registry
                .borrow_mut()
                .push((Arc::downgrade(&shared), length));
        });
        let mut work = Work {
            adapter,
            source: WarpSource::new(source, map.as_deref(), sample_rate)?,
            geometry: Geometry {
                source_offset: placement.source_offset_frames,
                length,
                params,
                map,
            },
            skip,
            resets: 0,
            reset_streak: 0,
            seam_adapter,
            seam_generation: 0,
            seam_stream: None,
            current: u64::MAX,
            generation: 0,
            write: first,
            scheduled_quantum_output: 0,
            primed_speed: initial_speed,
            fade: None,
            fade_old: [
                vec![0.0; daw_stretch::QUANTUM],
                vec![0.0; daw_stretch::QUANTUM],
            ],
            fade_new: [
                vec![0.0; daw_stretch::QUANTUM],
                vec![0.0; daw_stretch::QUANTUM],
            ],
            prime_scratch: [vec![0.0; CHUNK], vec![0.0; CHUNK]],
            failed: false,
            left: vec![0.0; CHUNK],
            right: vec![0.0; CHUNK],
        };
        // Fill the initial realtime lead before the graph is published. This
        // is control-thread work: it avoids advancing Play into a silent ring
        // while the first async prime runs, without adding callback waits.
        let seed_until = first.saturating_add(LEAD_FRAMES).min(length);
        let seed_renders = AtomicU64::new(0);
        while work.write < seed_until {
            if !work.step(&shared, &seed_renders) && work.write < seed_until {
                return Err(io::Error::other(
                    "could not prepare the initial warped audio buffer",
                ));
            }
        }
        let map_points = work.geometry.map.as_ref().cloned();
        let job = Arc::new(Job {
            shared,
            work: Mutex::new(work),
            renders: AtomicU64::new(0),
        });
        ensure_threads()?;
        {
            let mut live = lock(&LIVE);
            if live.len() >= MAX_WARPED_VOICES {
                return Err(io::Error::other(format!(
                    "at most {MAX_WARPED_VOICES} warped voices can play at once"
                )));
            }
            live.push(Arc::clone(&job));
        }
        WAKE.notify_all();
        Ok(Self {
            placement,
            source_id,
            params,
            mode,
            map_points,
            job,
            generation: 1,
            expected_position,
            published: first,
            last_block: None,
            seam_generation: 0,
            seam_window: None,
            seam_use: seek::SeamUse::Loop,
            loop_target: None,
        })
    }

    pub(super) fn app_work(&self) -> super::shared::AppWorkItem {
        let job: std::sync::Weak<Job> = Arc::downgrade(&self.job);
        job
    }

    /// Callback frames that had to play silence because the worker was behind
    /// or still priming after a jump (always zero in [`WarpMode::Offline`]).
    pub fn underruns(&self) -> u32 {
        self.job.shared.underruns.load(Ordering::Relaxed)
    }

    pub fn underrun_counter(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.job.shared.underruns)
    }

    /// Test-gates helper: whether the read-ahead worker has published at
    /// least `frames` frames from the current expected playback position.
    #[cfg(feature = "test-gates")]
    #[doc(hidden)]
    pub fn test_ready_for_playback(&self, frames: u64) -> bool {
        let relative = self
            .expected_position
            .saturating_sub(self.placement.start_frame);
        let produced = self.job.shared.produced.load(Ordering::Acquire);
        produced >> GENERATION_SHIFT == self.generation
            && (produced & POSITION_MASK) >= relative.saturating_add(frames)
    }

    pub(crate) fn worker_failed(&self) -> bool {
        self.job.shared.failed.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn mark_worker_failed_for_test(&self) {
        self.job.shared.failed.store(true, Ordering::Release);
    }

    pub(super) fn params(&self) -> WarpParams {
        self.params
    }

    /// The clip-timeline frame the voice expects next (test hook).
    #[cfg(test)]
    pub(super) fn expected_position(&self) -> u64 {
        self.expected_position
    }

    pub(super) fn mode(&self) -> WarpMode {
        self.mode
    }

    pub(super) fn map_points(&self) -> Option<&[WarpMapPoint]> {
        self.map_points.as_ref().map(|m| m.points())
    }

    pub(super) fn authored_anchors(&self) -> &[WarpMapPoint] {
        self.map_points.as_ref().map_or(&[], |m| &m.anchors[..])
    }

    /// Realtime safe: atomic loads and stores only.
    pub(super) fn sample(&mut self, position: u64, block: u64) -> StereoFrame {
        let Some(relative) = position
            .checked_sub(self.placement.start_frame)
            .filter(|relative| *relative < self.length())
        else {
            return StereoFrame::ZERO;
        };
        if position != self.expected_position {
            self.seam_window = self.ready_seam(relative).map(|seam| (seam, relative));
            self.request_restart(relative);
        }
        if self.last_block != Some(block) {
            self.finish_seek();
        }
        let shared = &self.job.shared;
        self.expected_position = position.saturating_add(1);
        if self.last_block != Some(block) || relative.abs_diff(self.published) >= PUBLISH_EVERY {
            self.last_block = Some(block);
            self.published = relative;
            shared.consumed.store(relative, Ordering::Release);
        }
        let pcm = loop {
            if let Some(frame) = self
                .seam_window
                .and_then(|window| read_seam(shared, window, relative))
            {
                break frame;
            }
            let produced = shared.produced.load(Ordering::Acquire);
            if produced >> GENERATION_SHIFT == self.generation
                && relative < (produced & POSITION_MASK)
            {
                let bits = shared.ring[relative as usize % RING_FRAMES].load(Ordering::Relaxed);
                break StereoFrame {
                    left: f32::from_bits((bits >> 32) as u32),
                    right: f32::from_bits(bits as u32),
                };
            }
            if self.mode == WarpMode::Realtime || shared.failed.load(Ordering::Acquire) {
                shared.underruns.fetch_add(1, Ordering::Relaxed);
                break StereoFrame::ZERO;
            }
            std::thread::yield_now();
        };
        self.placement.apply_envelope(pcm, position)
    }

    /// Asks the worker to restart at clip-relative frame `relative`.
    /// Realtime safe: atomic stores only.
    fn request_restart(&mut self, relative: u64) {
        self.generation = (self.generation + 1) & 0xFFFF;
        let shared = &self.job.shared;
        shared.consumed.store(relative, Ordering::Release);
        shared
            .request
            .store(pack(self.generation, relative), Ordering::Release);
        self.published = relative;
    }

    /// Restarts a voice left elsewhere by an earlier pass at the clip's first
    /// frame, before the playhead gets there. An entry whose seam is ready
    /// keeps it. Realtime safe: atomic loads and stores only.
    pub(super) fn cue_start(&mut self) {
        let start = self.placement.start_frame;
        if self.expected_position == start || self.ready_seam(0).is_some() {
            return;
        }
        self.seam_window = None;
        self.request_restart(0);
        self.expected_position = start;
    }

    /// Prepares a standby algorithm at clip-relative frame `target`, so a later
    /// jump to exactly that frame can play from the seam buffer at once instead
    /// of waiting for priming. Waits while a seek uses the buffer. Does not allocate.
    pub fn prepare_jump_to(&mut self, target: u64) {
        let target = target.min(self.length());
        self.loop_target = Some(target);
        if self.seam_use == seek::SeamUse::Loop {
            self.request_seam(target, SEAM_FRAMES);
        }
    }

    /// The target of the seam request most recently stored by
    /// [`WarpedLaneClip::prepare_jump_to`], or `None` if none is pending (test hook).
    #[cfg(test)]
    pub(super) fn requested_seam_target(&self) -> Option<u64> {
        let request = self.job.shared.seam_request.load(Ordering::Acquire);
        (request >> GENERATION_SHIFT != 0).then_some(request & POSITION_MASK)
    }

    /// Loop-seam partners are not rendered for warped clips (see module docs).
    pub(super) fn seam_sample(&self, _position: u64) -> StereoFrame {
        StereoFrame::ZERO
    }

    fn length(&self) -> u64 {
        self.placement
            .end_frame
            .saturating_sub(self.placement.start_frame)
    }

    /// Chunks the pool has rendered for this voice.
    #[cfg(test)]
    fn renders(&self) -> u64 {
        self.job.renders.load(Ordering::Relaxed)
    }

    /// Seam frames ready for the current seam request.
    #[cfg(test)]
    fn seam_frames_ready(&self) -> u64 {
        self.job.shared.seam_ready.load(Ordering::Acquire) & POSITION_MASK
    }

    /// Adapter resets seen by this voice.
    #[cfg(test)]
    fn resets_seen(&self) -> u32 {
        lock(&self.job.work).resets
    }
}

impl Drop for WarpedLaneClip {
    fn drop(&mut self) {
        super::shared::AppWork::end(&*self.job);
    }
}

impl super::shared::AppWork for Job {
    fn end(&self) {
        self.shared.stop.store(true, Ordering::Release);
        lock(&LIVE).retain(|job| !std::ptr::eq(&raw const **job, self));
    }
}

/// Spawns the shared worker threads the first time a voice is built.
fn ensure_threads() -> io::Result<()> {
    let mut started = lock(&THREADS);
    while *started < POOL_THREADS {
        std::thread::Builder::new()
            .name(format!("rusty-warp-{started}"))
            .spawn(pool_worker)?;
        *started += 1;
    }
    Ok(())
}

fn pool_worker() {
    // What it adds to a voice stays next to what the callback reads of it.
    let _shared = crate::process::shared_scope();
    loop {
        let jobs: Vec<Arc<Job>> = lock(&LIVE).clone();
        let mut progressed = false;
        for job in &jobs {
            // A job locked by another worker is being served; skip it.
            if let Ok(mut work) = job.work.try_lock() {
                progressed |= work.step(&job.shared, &job.renders);
            }
        }
        drop(jobs);
        let guard = lock(&LIVE);
        if guard.is_empty() {
            drop(WAKE.wait(guard));
        } else if !progressed {
            drop(WAKE.wait_timeout(guard, IDLE_WAIT));
        }
    }
}

/// Output frames to throw away after priming so the first kept frame lines up
/// with the source: the algorithm's delay is `input_latency / speed +
/// output_latency` output frames (measured in the slice 0 qualification).
fn compensation_frames(adapter: &GridStretcher, speed: f64) -> usize {
    let speed = speed.clamp(daw_stretch::MIN_SPEED, daw_stretch::MAX_SPEED);
    (adapter.input_latency() as f64 / speed + adapter.output_latency() as f64).round() as usize
}

impl Work {
    /// Does one unit of work for this voice: a restart, or one chunk of
    /// output. Returns whether anything was rendered.
    fn step(&mut self, shared: &Shared, renders: &AtomicU64) -> bool {
        if self.failed || shared.stop.load(Ordering::Acquire) {
            return false;
        }
        let request = shared.request.load(Ordering::Acquire);
        if request != self.current {
            self.current = request;
            self.generation = request >> GENERATION_SHIFT;
            self.write = request & POSITION_MASK;
            if self.continue_seam(shared) {
                renders.fetch_add(1, Ordering::Relaxed);
                return true;
            }
            let first = self.timeline_source(self.write);
            if !self.prime(first) {
                return self.fail(shared);
            }
            shared
                .produced
                .store(pack(self.generation, self.write), Ordering::Release);
            renders.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        let seam = shared.seam_request.load(Ordering::Acquire);
        // The standby stretcher belongs to the fade until it completes.
        if self.fade.is_none() && seam >> GENERATION_SHIFT != self.seam_generation {
            self.seam_generation = seam >> GENERATION_SHIFT;
            self.prime_seam(shared, self.seam_generation, seam & POSITION_MASK);
            renders.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        let consumed = shared.consumed.load(Ordering::Acquire);
        let end = (consumed + LEAD_FRAMES)
            .min(consumed + RING_FRAMES as u64 - MARGIN)
            .min(self.geometry.length);
        if self.write >= end {
            return false;
        }
        let n = CHUNK.min((end - self.write) as usize);
        let fade_reset = if let Some(map) = self.geometry.map.clone() {
            match self.render_mapped(&map, n) {
                MappedRender::Complete => false,
                MappedRender::Reset => true,
                MappedRender::Failed => return self.fail(shared),
            }
        } else {
            let _ = self.adapter.render(
                &mut [&mut self.left[..n], &mut self.right[..n]],
                |start, out| self.source.read(start, out),
            );
            false
        };
        if self.source.failed() {
            return self.fail(shared);
        }
        if fade_reset || self.adapter.resets() != self.resets {
            // The chunk is damaged. Restart without publishing its contents.
            self.reset_streak += 1;
            if self.reset_streak > MAX_RESET_RESTARTS {
                return self.fail(shared);
            }
            // Restart where a jump to the unwritten output frame would start:
            // the adapter's own read position is ahead of the output by its
            // latency, so it would shift the timeline.
            let at = self.timeline_source(self.write);
            if !self.prime(at) {
                return self.fail(shared);
            }
            renders.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        self.source
            .mix_attacks(self.write, &mut self.left[..n], &mut self.right[..n]);
        for i in 0..n {
            let bits =
                (u64::from(self.left[i].to_bits()) << 32) | u64::from(self.right[i].to_bits());
            shared.ring[(self.write as usize + i) % RING_FRAMES].store(bits, Ordering::Relaxed);
        }
        self.write += n as u64;
        self.reset_streak = 0;
        shared
            .produced
            .store(pack(self.generation, self.write), Ordering::Release);
        renders.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// Source frame that clip-relative output frame `output` plays from.
    fn timeline_source(&self, output: u64) -> u64 {
        if let Some(map) = self.geometry.map.as_ref() {
            return map
                .source_at(i128::from(output))
                .round()
                .clamp(0.0, u64::MAX as f64) as u64;
        }
        let speed = self
            .geometry
            .params
            .speed
            .clamp(daw_stretch::MIN_SPEED, daw_stretch::MAX_SPEED);
        self.geometry.source_offset + (output as f64 * speed).round() as u64
    }

    /// Starts the algorithm at `source_frame` and discards the start-up part.
    fn prime(&mut self, source_frame: u64) -> bool {
        self.fade = None;
        let speed = self
            .geometry
            .map
            .as_ref()
            .map_or(self.geometry.params.speed, |map| {
                map.speed_for_quantum(i128::from(self.write))
            });
        self.skip = compensation_frames(&self.adapter, speed);
        let mut params = self.geometry.params;
        params.speed = speed;
        let started = prime_adapter(
            &mut self.adapter,
            &mut self.source,
            params,
            self.skip,
            source_frame,
            &mut self.left,
            &mut self.right,
        );
        let started = started && !self.source.failed();
        self.resets = self.adapter.resets();
        if started {
            self.primed_speed = speed;
            self.scheduled_quantum_output =
                i128::from(self.write) + self.adapter.pending_output_frames() as i128;
        }
        started
    }

    /// Re-primes the standby stretcher at output frame `at` (speed `speed`)
    /// and starts the crossfade. Its skip uses the new speed, which removes the
    /// start-up error that a fixed skip leaves after a speed change.
    fn begin_fade(&mut self, at: u64, speed: f64) -> bool {
        self.seam_stream = None;
        let source = self.timeline_source(at);
        let skip = compensation_frames(&self.seam_adapter, speed);
        let mut params = self.geometry.params;
        params.speed = speed;
        // Own scratch: the chunk buffers already hold this chunk's pre-knot output.
        let [scratch_left, scratch_right] = &mut self.prime_scratch;
        if !prime_adapter(
            &mut self.seam_adapter,
            &mut self.source,
            params,
            skip,
            source,
            scratch_left,
            scratch_right,
        ) {
            return false;
        }
        self.fade = Some(Fade {
            knot: at,
            quantum: i128::from(at) + self.seam_adapter.pending_output_frames() as i128,
            speed,
            resets: self.seam_adapter.resets(),
        });
        true
    }

    /// Renders `n` output frames from `self.write` on the mapped schedule,
    /// crossfading at speed knots. Fade boundaries are absolute output frames,
    /// so the output does not depend on how the worker chunks the render.
    fn render_mapped(&mut self, map: &WarpPlaybackMap, n: usize) -> MappedRender {
        let base = self.write;
        let mut done = 0usize;
        while done < n {
            let at = base + done as u64;
            // Knot checks only on absolute quantum boundaries: a piece may start
            // mid-quantum when the chunk ends there, and must not check then.
            if self.fade.is_none() && at.is_multiple_of(daw_stretch::QUANTUM as u64) {
                let speed = map.speed_for_quantum(i128::from(at));
                if (speed / self.primed_speed - 1.0).abs() > KNOT_RATIO
                    && !self.begin_fade(at, speed)
                {
                    return MappedRender::Failed;
                }
            }
            // Pieces end on absolute quantum boundaries, so knot checks happen on
            // the same frames whatever chunk size the worker renders with.
            let to_boundary = daw_stretch::QUANTUM - (at % daw_stretch::QUANTUM as u64) as usize;
            let mut piece = (n - done).min(to_boundary);
            match self.fade {
                None => {
                    let output = &mut self.scheduled_quantum_output;
                    let _ = self.adapter.render_scheduled(
                        &mut [
                            &mut self.left[done..done + piece],
                            &mut self.right[done..done + piece],
                        ],
                        |_| {
                            let speed = map.speed_for_quantum(*output);
                            *output += daw_stretch::QUANTUM as i128;
                            speed
                        },
                        |start, out| self.source.read(start, out),
                    );
                    done += piece;
                }
                Some(mut fade) => {
                    piece = piece.min((fade.knot + KNOT_FADE - at) as usize);
                    let output = &mut self.scheduled_quantum_output;
                    let [old_left, old_right] = &mut self.fade_old;
                    let _ = self.adapter.render_scheduled(
                        &mut [&mut old_left[..piece], &mut old_right[..piece]],
                        |_| {
                            let speed = map.speed_for_quantum(*output);
                            *output += daw_stretch::QUANTUM as i128;
                            speed
                        },
                        |start, out| self.source.read(start, out),
                    );
                    let [new_left, new_right] = &mut self.fade_new;
                    let _ = self.seam_adapter.render_scheduled(
                        &mut [&mut new_left[..piece], &mut new_right[..piece]],
                        |_| {
                            let speed = map.speed_for_quantum(fade.quantum);
                            fade.quantum += daw_stretch::QUANTUM as i128;
                            speed
                        },
                        |start, out| self.source.read(start, out),
                    );
                    if self.adapter.resets() != self.resets
                        || self.seam_adapter.resets() != fade.resets
                    {
                        return MappedRender::Reset;
                    }
                    for j in 0..piece {
                        let index = (at + j as u64 - fade.knot) as f64;
                        let theta = (index + 0.5) / KNOT_FADE as f64 * std::f64::consts::FRAC_PI_2;
                        let (old_weight, new_weight) = (theta.cos() as f32, theta.sin() as f32);
                        self.left[done + j] =
                            old_weight * self.fade_old[0][j] + new_weight * self.fade_new[0][j];
                        self.right[done + j] =
                            old_weight * self.fade_old[1][j] + new_weight * self.fade_new[1][j];
                    }
                    done += piece;
                    if at + piece as u64 == fade.knot + KNOT_FADE {
                        // The re-primed stream becomes the voice's stream.
                        std::mem::swap(&mut self.adapter, &mut self.seam_adapter);
                        self.fade = None;
                        self.scheduled_quantum_output = fade.quantum;
                        self.primed_speed = fade.speed;
                        self.resets = self.adapter.resets();
                    } else {
                        self.fade = Some(fade);
                    }
                }
            }
        }
        MappedRender::Complete
    }

    fn fail(&mut self, shared: &Shared) -> bool {
        self.failed = true;
        shared.failed.store(true, Ordering::Release);
        false
    }
}

/// Starts `adapter` at `source_frame` and discards `skip` output frames.
fn prime_adapter(
    adapter: &mut GridStretcher,
    source: &mut WarpSource,
    params: WarpParams,
    skip: usize,
    source_frame: u64,
    left: &mut [f32],
    right: &mut [f32],
) -> bool {
    let mut read = |start: u64, out: &mut [&mut [f32]]| source.read(start, out);
    if adapter
        .start(source_frame, params.speed, params.semitones, &mut read)
        .is_err()
    {
        return false;
    }
    let resets = adapter.resets();
    let mut remaining = skip;
    while remaining > 0 {
        let n = remaining.min(CHUNK);
        if adapter
            .render(&mut [&mut left[..n], &mut right[..n]], &mut read)
            .is_err()
            || adapter.resets() != resets
        {
            return false;
        }
        remaining -= n;
    }
    true
}

/// Reads one frame of a seam window, or `None` when the window does not cover
/// `relative` or the seam buffer changed while reading.
fn read_seam(
    shared: &Shared,
    (generation, target): (u64, u64),
    relative: u64,
) -> Option<StereoFrame> {
    let offset = relative.checked_sub(target)?;
    if offset >= SEAM_FRAMES as u64 {
        return None;
    }
    let before = shared.seam_ready.load(Ordering::Acquire);
    if before >> GENERATION_SHIFT != generation || offset >= before & POSITION_MASK {
        return None;
    }
    let bits = shared.seam_ring[offset as usize].load(Ordering::Relaxed);
    if shared.seam_ready.load(Ordering::Acquire) != before {
        return None;
    }
    Some(StereoFrame {
        left: f32::from_bits((bits >> 32) as u32),
        right: f32::from_bits(bits as u32),
    })
}

/// Next seam or main generation, skipping zero (which means "none").
fn next_generation(generation: u64) -> u64 {
    match (generation + 1) & 0xFFFF {
        0 => 1,
        next => next,
    }
}

fn read_source(source: &[StereoFrame], start: u64, out: &mut [&mut [f32]]) {
    let Ok(start) = usize::try_from(start) else {
        return;
    };
    let available = source.get(start..).unwrap_or(&[]);
    for (i, frame) in available.iter().take(out[0].len()).enumerate() {
        out[0][i] = frame.left;
        out[1][i] = frame.right;
    }
}

/// Every warped voice registers in the process-wide [`LIVE`] pool, which is
/// capped at [`MAX_WARPED_VOICES`]. Tests that build a warped voice take this
/// lock so the voice-cap test cannot fill the pool under another test.
#[cfg(test)]
static TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(crate) fn test_serial() -> MutexGuard<'static, ()> {
    lock(&TEST_LOCK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::ClipPlayback;
    use crate::graph::{ClipLane, LaneClipSource};
    use daw_core::CrossfadeCurve;

    #[test]
    fn isolated_attacks_use_authored_anchors_and_finite_pcm() {
        let map = WarpPlaybackMap::new(
            (0..=16)
                .map(|i| WarpMapPoint {
                    source_frame: i * 64,
                    output_frame: i * 64,
                })
                .collect(),
        )
        .unwrap()
        .with_authored_anchors(&[0, 256, 1024])
        .unwrap();
        let mut pcm = vec![
            StereoFrame {
                left: 0.0,
                right: 0.0
            };
            1024
        ];
        pcm[256..400].fill(StereoFrame {
            left: 0.8,
            right: -0.5,
        });
        pcm[640..650].fill(StereoFrame {
            left: 0.6,
            right: 0.4,
        });
        let source: Arc<[StereoFrame]> = pcm.clone().into();
        let prepared = WarpSource::new(Box::new(source), Some(&map), 48_000).unwrap();
        assert_eq!(prepared.attacks.len(), 1);
        assert_eq!(prepared.attacks[0].length, 144);
        pcm[270].left = f32::NAN;
        assert!(
            WarpSource::new(
                Box::new(Arc::<[StereoFrame]>::from(pcm)),
                Some(&map),
                48_000
            )
            .unwrap()
            .attacks
            .is_empty()
        );
    }

    const RATE: u32 = 48_000;

    /// The voice cap and the idle-cost assertions read process-wide state, so
    /// tests in this module run one at a time (and one at a time with every
    /// other test in the crate that builds a warped voice).
    fn serial() -> MutexGuard<'static, ()> {
        super::test_serial()
    }

    pub(super) fn placement(start: u64, length: u64, offset: u64) -> LaneClipPlacement {
        LaneClipPlacement {
            start_frame: start,
            end_frame: start + length,
            source_offset_frames: offset,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            crossfade_frames: 0,
            crossfade_curve: CrossfadeCurve::EqualPower,
            play: ClipPlayback::NORMAL,
        }
    }

    /// A 3 kHz burst, 6 ms long, Hann shaped, centred on `centre`.
    pub(super) fn burst_source(frames: usize, centre: usize) -> Arc<[StereoFrame]> {
        let half = 144usize;
        (0..frames)
            .map(|i| {
                let d = i as i64 - centre as i64;
                if d.unsigned_abs() as usize >= half {
                    return StereoFrame::ZERO;
                }
                let window = 0.5 + 0.5 * (std::f32::consts::PI * d as f32 / half as f32).cos();
                let v = window * (std::f32::consts::TAU * 3000.0 * d as f32 / RATE as f32).sin();
                StereoFrame { left: v, right: v }
            })
            .collect()
    }

    fn render(clip: &mut WarpedLaneClip, from: u64, frames: u64) -> Vec<StereoFrame> {
        (from..from + frames)
            .map(|position| clip.sample(position, position / 128))
            .collect()
    }

    fn centroid(out: &[StereoFrame]) -> f64 {
        let (mut weighted, mut total) = (0.0f64, 0.0f64);
        for (i, frame) in out.iter().enumerate() {
            let energy = f64::from(frame.left).powi(2);
            weighted += energy * i as f64;
            total += energy;
        }
        weighted / total
    }

    /// A voice whose playback starts at `playhead` (a 60 000-frame clip at
    /// `start`), built without the export convention so tests can compare
    /// against voices created at a position.
    fn voice_at(
        source: &Arc<[StereoFrame]>,
        speed: f64,
        semitones: f32,
        mode: WarpMode,
        start: u64,
        playhead: u64,
    ) -> WarpedLaneClip {
        let params = WarpParams {
            speed,
            semitones,
            seed: 3,
            accurate_pitch: false,
            tonality_hz: 0.0,
        };
        WarpedLaneClip::build(
            placement(start, 60_000, 0),
            Box::new(Arc::clone(source)),
            WarpSourceKey::Resident(source.as_ptr() as usize),
            RATE,
            params,
            mode,
            playhead,
            None,
        )
        .unwrap()
    }

    fn bits(frames: &[StereoFrame]) -> Vec<(u32, u32)> {
        frames
            .iter()
            .map(|f| (f.left.to_bits(), f.right.to_bits()))
            .collect()
    }

    /// The first kept frame must line up with the source: the burst centroid
    /// lands within 32 frames (0.67 ms) of `centre / speed` at every speed,
    /// with and without a pitch shift.
    #[test]
    fn output_is_aligned_with_the_source_timeline() {
        let _serial = serial();
        for (speed, semitones) in [
            (0.5, 0.0),
            (0.75, 0.0),
            (1.0, 0.0),
            (1.0, 3.0),
            (1.5, 0.0),
            (2.0, 0.0),
        ] {
            let centre = 24_000usize;
            let source = burst_source(80_000, centre);
            let mut voice = voice_at(&source, speed, semitones, WarpMode::Offline, 0, 0);
            let out = render(&mut voice, 0, 60_000);
            let error = centroid(&out) - centre as f64 / speed;
            assert!(
                error.abs() <= 32.0,
                "speed {speed} {semitones:+} st: {error:+.1} frames"
            );
        }
    }

    /// Offline output is exactly what the adapter produces when driven
    /// directly (start, discard the compensation frames, render), whatever the
    /// worker's timing.
    #[test]
    fn offline_output_equals_the_adapter_driven_directly() {
        let _serial = serial();
        let source = burst_source(80_000, 20_000);
        for (speed, semitones) in [(1.0, 0.0), (0.8, 2.0), (0.4, 0.0), (1.3, -5.0)] {
            let mut voice = voice_at(&source, speed, semitones, WarpMode::Offline, 500, 500);
            let got = render(&mut voice, 500, 20_000);
            assert_eq!(voice.underruns(), 0);

            let mut adapter = GridStretcher::new(2, RATE, 3).unwrap();
            let read = |start: u64, out: &mut [&mut [f32]]| read_source(&source, start, out);
            adapter.start(0, speed, semitones, read).unwrap();
            let skip = compensation_frames(&adapter, speed);
            let mut scratch = [vec![0.0f32; skip], vec![0.0f32; skip]];
            let [l, r] = &mut scratch;
            adapter.render(&mut [&mut l[..], &mut r[..]], read).unwrap();
            let mut left = vec![0.0f32; 20_000];
            let mut right = vec![0.0f32; 20_000];
            adapter
                .render(&mut [&mut left[..], &mut right[..]], read)
                .unwrap();
            let want: Vec<_> = left
                .iter()
                .zip(&right)
                .map(|(l, r)| (l.to_bits(), r.to_bits()))
                .collect();
            assert_eq!(bits(&got), want, "speed {speed} {semitones:+} st");
        }
    }

    #[test]
    fn legacy_three_times_ratio_uses_the_same_advance_for_priming_and_seeking() {
        let _serial = serial();
        let source = burst_source(100_000, 30_000);
        let voice = voice_at(&source, 3.0, 0.0, WarpMode::Offline, 1_000, 1_000);
        let mut work = lock(&voice.job.work);
        work.write = 8_000;
        let source_frame = work.timeline_source(work.write);
        assert_eq!(source_frame, 24_000);
        assert!(work.prime(source_frame));
        let expected_skip = (work.adapter.input_latency() as f64 / 3.0
            + work.adapter.output_latency() as f64)
            .round() as usize;
        assert_eq!(work.skip, expected_skip);
        let advanced = work.adapter.quantum_index() * daw_stretch::QUANTUM as u64 * 3;
        assert_eq!(work.adapter.source_position(), source_frame + advanced);
    }

    /// Export convention: an offline voice renders from its clip start, so
    /// the playhead it was built with cannot change the output.
    #[test]
    fn offline_playhead_does_not_change_the_export() {
        let _serial = serial();
        let source = burst_source(80_000, 20_000);
        let params = WarpParams {
            speed: 0.8,
            semitones: 1.0,
            seed: 3,
            accurate_pitch: false,
            tonality_hz: 0.0,
        };
        let build = |playhead| {
            WarpedLaneClip::new(
                placement(1000, 60_000, 0),
                Arc::clone(&source),
                RATE,
                params,
                WarpMode::Offline,
                playhead,
            )
            .unwrap()
        };
        // Pins the rule itself: an export voice starts at the clip start whatever
        // the playhead is. Reverting the Offline arm to `playhead` fails here.
        assert_eq!(build(1000 + 9_000).expected_position(), 1000);
        assert_eq!(build(1000).expected_position(), 1000);
        let from_start = render(&mut build(1000), 1000, 12_000);
        let from_elsewhere = render(&mut build(1000 + 9_000), 1000, 12_000);
        assert_eq!(bits(&from_start), bits(&from_elsewhere));
    }

    /// A jump (seek, or a loop wrap back to an earlier frame) must give the
    /// same bits as a voice created at that position.
    #[test]
    fn jumps_reproduce_a_voice_created_there() {
        let _serial = serial();
        let source = burst_source(80_000, 20_000);
        for (speed, semitones) in [(1.0, 2.0), (0.4, 0.0)] {
            let mut voice = voice_at(&source, speed, semitones, WarpMode::Offline, 1000, 1000);
            let _ = render(&mut voice, 1000, 3000);
            for target in [1000 + 30_000u64, 1000 + 100, 1000] {
                let got = render(&mut voice, target, 4000);
                let mut fresh =
                    voice_at(&source, speed, semitones, WarpMode::Offline, 1000, target);
                let want = render(&mut fresh, target, 4000);
                assert_eq!(bits(&got), bits(&want), "speed {speed} target {target}");
            }
        }
    }

    /// A speed knot must land every click within 1000 frames of its mapped
    /// position, and a steady tone must keep its level across the knot. Both
    /// are measured offline for several speed pairs inside the 2.0x cap.
    #[test]
    fn knot_keeps_clicks_within_tolerance_and_level_across_speed_pairs() {
        let _serial = serial();
        const KNOT: u64 = 24_000;
        const OUT: u64 = 80_000;
        let pairs = [
            (1.0, 1.333),
            (0.5, 1.0),
            (0.75, 1.6),
            (1.0, 2.0),
            (1.333, 0.75),
        ];
        for (s1, s2) in pairs {
            let split = (s1 * KNOT as f64).round() as u64;
            let end_src = split + (s2 * (OUT - KNOT) as f64).round() as u64;
            let map = Arc::new(
                WarpPlaybackMap::new(vec![
                    WarpMapPoint {
                        output_frame: 0,
                        source_frame: 0,
                    },
                    WarpMapPoint {
                        output_frame: KNOT,
                        source_frame: split,
                    },
                    WarpMapPoint {
                        output_frame: OUT,
                        source_frame: end_src,
                    },
                ])
                .unwrap(),
            );
            let build = |source: Arc<[StereoFrame]>| {
                WarpedLaneClip::new_mapped(
                    placement(0, OUT, 0),
                    source,
                    RATE,
                    WarpParams {
                        speed: 1.0,
                        semitones: 0.0,
                        seed: 3,
                        tonality_hz: 0.0,
                        accurate_pitch: false,
                    },
                    WarpMode::Offline,
                    0,
                    Arc::clone(&map),
                )
                .unwrap()
            };

            // Clicks: 48-sample decaying ramps every 4000 source frames.
            let clicks: Vec<u64> = (0..40).map(|j| 4_000 * j + 500).collect();
            let mut src = vec![StereoFrame::ZERO; 200_000];
            for &p in &clicks {
                for k in 0..48 {
                    let v = 0.8 * (1.0 - k as f32 / 64.0);
                    src[p as usize + k] = StereoFrame { left: v, right: v };
                }
            }
            let mut voice = build(Arc::from(src));
            let out = render(&mut voice, 0, OUT);
            let inverse = |p: u64| {
                if p < split {
                    p as f64 / s1
                } else {
                    KNOT as f64 + (p - split) as f64 / s2
                }
            };
            let mut checked = 0;
            for &p in &clicks {
                if p + 48 >= end_src {
                    continue;
                }
                let expected = inverse(p).round() as i64;
                if expected < 3_000 || expected > OUT as i64 - 3_000 {
                    continue;
                }
                checked += 1;
                // Search radius below half the click spacing, so a neighbour cannot win.
                let (landed, peak) = ((expected - 1_500)..(expected + 1_500))
                    .map(|f| (f, out[f as usize].left.abs()))
                    .fold((0_i64, 0.0_f32), |best, cur| {
                        if cur.1 > best.1 { (cur.0, cur.1) } else { best }
                    });
                assert!(peak > 0.1, "{s1}->{s2}: click {p} lost, peak {peak}");
                assert!(
                    (landed - expected).abs() <= 1_000,
                    "{s1}->{s2}: click {p} expected {expected}, landed {landed}"
                );
            }
            assert!(
                checked >= 10,
                "{s1}->{s2}: too few clicks checked ({checked})"
            );

            // Level across the knot for a steady tone.
            let tone: Vec<StereoFrame> = (0..200_000)
                .map(|i| {
                    let v = 0.5 * (std::f32::consts::TAU * 1_000.0 * i as f32 / RATE as f32).sin();
                    StereoFrame { left: v, right: v }
                })
                .collect();
            let mut voice = build(Arc::from(tone));
            let out = render(&mut voice, 0, OUT);
            let rms = |from: u64| {
                let window = &out[from as usize..(from + 1_024) as usize];
                (window
                    .iter()
                    .map(|f| f64::from(f.left).powi(2))
                    .sum::<f64>()
                    / 1_024.0)
                    .sqrt()
            };
            // Reference: each segment's own steady level away from the knot, so
            // a stretcher gain at this ratio is not counted as a knot dip.
            let far = |range: std::ops::Range<u64>| {
                range
                    .step_by(128)
                    .map(&rms)
                    .fold(f64::INFINITY, |a, b| a.min(b))
            };
            let reference = far(8_000..16_000).min(far(40_000..48_000));
            let worst = (KNOT - 4_096..KNOT + 4_096)
                .step_by(128)
                .map(rms)
                .fold(f64::INFINITY, f64::min);
            let dip_db = -20.0 * (worst / reference).log10();
            println!("KNOT_MEASURE {s1}->{s2} worst_level_dip_db={dip_db:.3}");
            assert!(
                dip_db < 0.5,
                "{s1}->{s2}: level dip {dip_db:.3} dB across the knot"
            );
        }
    }

    /// After priming, the adapter's buffered output is the next output the
    /// callback will emit, so the next quantum to produce starts at
    /// `write + pending`. A sign error here shifts every scheduled speed.
    #[test]
    fn next_scheduled_quantum_follows_the_buffered_output() {
        let _serial = serial();
        let source = burst_source(100_000, 20_000);
        let map = Arc::new(
            WarpPlaybackMap::new(vec![
                WarpMapPoint {
                    output_frame: 0,
                    source_frame: 0,
                },
                WarpMapPoint {
                    output_frame: 60_000,
                    source_frame: 76_000,
                },
            ])
            .unwrap(),
        );
        let voice = WarpedLaneClip::new_mapped(
            placement(0, 60_000, 0),
            Arc::clone(&source),
            RATE,
            WarpParams {
                speed: 1.0,
                semitones: 0.0,
                seed: 3,
                tonality_hz: 0.0,
                accurate_pitch: false,
            },
            WarpMode::Offline,
            0,
            map,
        )
        .unwrap();
        let mut work = lock(&voice.job.work);
        let write = work.write;
        let timeline = work.timeline_source(write);
        assert!(work.prime(timeline));
        let pending = work.adapter.pending_output_frames() as i128;
        assert!(
            pending > 0,
            "priming left nothing buffered; the test would be vacuous"
        );
        assert_eq!(
            work.scheduled_quantum_output,
            i128::from(write) + pending,
            "the next quantum must start after the buffered output"
        );
    }

    #[test]
    fn mapped_schedule_seek_reproduces_a_voice_created_at_the_off_quantum_target() {
        let _serial = serial();
        let source = burst_source(100_000, 20_000);
        let map = Arc::new(
            WarpPlaybackMap::new(vec![
                WarpMapPoint {
                    output_frame: 0,
                    source_frame: 0,
                },
                WarpMapPoint {
                    output_frame: 15_001,
                    source_frame: 16_001,
                },
                WarpMapPoint {
                    output_frame: 60_000,
                    source_frame: 76_000,
                },
            ])
            .unwrap(),
        );
        let build = |playhead| {
            WarpedLaneClip::new_mapped(
                placement(1_000, 60_000, 0),
                Arc::clone(&source),
                RATE,
                WarpParams {
                    speed: 1.0,
                    semitones: 0.0,
                    seed: 3,
                    accurate_pitch: false,
                    tonality_hz: 0.0,
                },
                WarpMode::Offline,
                playhead,
                Arc::clone(&map),
            )
            .unwrap()
        };
        let mut jumped = build(1_000);
        let _ = render(&mut jumped, 1_000, 3_000);
        let target = 1_000 + 30_077;
        let got = render(&mut jumped, target, 4_000);
        let mut fresh = build(target);
        let want = render(&mut fresh, target, 4_000);
        assert_eq!(bits(&got), bits(&want));
        assert_eq!(jumped.underruns(), 0);
    }

    /// In realtime mode a jump may play silence while the worker primes, but
    /// never stale or wrong audio: every frame is either silent or exactly the
    /// offline result for that position, and the right audio arrives.
    #[test]
    fn realtime_jumps_are_silent_or_right_never_stale() {
        let _serial = serial();
        let source = burst_source(80_000, 20_000);
        let mut reference = voice_at(&source, 1.0, 0.0, WarpMode::Offline, 0, 0);
        let before = render(&mut reference, 0, 12_000);
        // After a jump the voice restarts there, so its reference is a voice
        // created at the target, not the continuous render.
        let target = 19_000u64;
        let mut restarted = voice_at(&source, 1.0, 0.0, WarpMode::Offline, 0, target);
        let after = render(&mut restarted, target, 11_000);
        let mut voice = voice_at(&source, 1.0, 0.0, WarpMode::Realtime, 0, 0);
        let check = |voice: &mut WarpedLaneClip,
                     from: u64,
                     frames: u64,
                     want: &[StereoFrame],
                     base: u64|
         -> u64 {
            let mut right = 0;
            for p in from..from + frames {
                let got = voice.sample(p, p / 128);
                let expected = want[(p - base) as usize];
                assert!(
                    got == StereoFrame::ZERO || bits(&[got]) == bits(&[expected]),
                    "wrong audio at {p}"
                );
                if got == expected && got != StereoFrame::ZERO {
                    right += 1;
                }
            }
            right
        };
        let mut position = 0u64;
        while position < 12_000 - 128 {
            check(&mut voice, position, 128, &before, 0);
            position += 128;
            std::thread::sleep(Duration::from_millis(1));
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let (mut heard, mut p) = (0, target);
        while heard == 0 && std::time::Instant::now() < deadline {
            if p + 128 >= target + 11_000 {
                // A busy machine may not prime in time: jump there again.
                p = target;
            }
            heard += check(&mut voice, p, 128, &after, target);
            p += 128;
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(heard > 0, "audio never arrived after the jump");
    }

    /// A lost engine process keeps its graph for good. The app's threads and
    /// plug-ins must not go on for it, or later songs run out of voices.
    #[test]
    fn a_graph_that_is_never_dropped_gives_back_its_voices_and_plugins() {
        use crate::graph::{GraphBuilder, LaneClipSource, NodeSpec, Source, shared::AppWorkList};
        let _serial = serial();
        let source = burst_source(80_000, 20_000);
        let voice = || voice_at(&source, 1.0, 0.0, WarpMode::Realtime, 0, 0);
        let (plugin, worker) = crate::live_plugin::live_plugin_pair();
        let mut node = NodeSpec::master(1);
        let clips = (0..MAX_WARPED_VOICES).map(|_| LaneClipSource::Warped(Box::new(voice())));
        node.source = Source::prepared_clip_lane(clips.collect());
        node.effects.add_live(plugin);
        let mut builder = GraphBuilder::new(RATE);
        builder.add_node(node);
        let graph = builder.build().unwrap();

        let work = AppWorkList::default();
        work.add(graph.app_work());
        std::mem::forget(graph);
        assert!(!worker.stopped());
        work.end_awaited();
        assert!(!worker.stopped(), "its unsaved sound is lost");
        assert_eq!(lock(&LIVE).len(), MAX_WARPED_VOICES);
        work.end();
        assert!(worker.stopped(), "the plug-in runs on");
        assert_eq!(lock(&LIVE).len(), 0, "the voices stay taken");
        drop(voice());
    }

    /// Voice cap and idle cost. Past [`MAX_WARPED_VOICES`] construction fails;
    /// a dropped voice frees its slot; caught-up voices stop rendering, so an
    /// idle pool costs nothing.
    #[test]
    fn voices_are_capped_and_caught_up_voices_stop_rendering() {
        let _serial = serial();
        let source = burst_source(80_000, 20_000);
        let mut voices: Vec<_> = (0..MAX_WARPED_VOICES)
            .map(|_| voice_at(&source, 1.0, 0.0, WarpMode::Realtime, 0, 0))
            .collect();
        let extra = WarpedLaneClip::new(
            placement(0, 60_000, 0),
            Arc::clone(&source),
            RATE,
            WarpParams {
                speed: 1.0,
                semitones: 0.0,
                seed: 3,
                accurate_pitch: false,
                tonality_hz: 0.0,
            },
            WarpMode::Realtime,
            0,
        );
        assert!(extra.is_err(), "the voice cap must refuse a 17th voice");
        assert!(pool_is_bounded(), "pool must stay bounded");

        // Let every voice fill its lead, then measure a quiet window.
        std::thread::sleep(Duration::from_millis(300));
        let before: Vec<u64> = voices.iter().map(|v| v.renders()).collect();
        std::thread::sleep(Duration::from_millis(300));
        for (voice, was) in voices.iter().zip(before) {
            assert!(
                voice.renders() - was <= 2,
                "a caught-up voice kept rendering: {} chunks in 300 ms",
                voice.renders() - was
            );
        }

        voices.pop();
        let replacement = WarpedLaneClip::new(
            placement(0, 60_000, 0),
            Arc::clone(&source),
            RATE,
            WarpParams {
                speed: 1.0,
                semitones: 0.0,
                seed: 3,
                accurate_pitch: false,
                tonality_hz: 0.0,
            },
            WarpMode::Realtime,
            0,
        );
        assert!(replacement.is_ok(), "a dropped voice must free its slot");
    }

    /// The pool never has more threads than [`POOL_THREADS`].
    fn pool_is_bounded() -> bool {
        *lock(&THREADS) <= POOL_THREADS
    }

    /// An algorithm reset (here from runaway input beyond the output limit)
    /// must never publish damaged audio. Runaway input keeps resetting, so the
    /// voice gives up after a bounded number of restarts and goes silent
    /// instead of spinning. Recovery from a transient reset is not covered: no
    /// finite, realistic input in the test set triggers one.
    #[test]
    fn runaway_input_resets_are_bounded_and_never_published() {
        let _serial = serial();
        let mut samples = burst_source(80_000, 20_000).to_vec();
        for (frame, later) in samples.iter_mut().zip(burst_source(80_000, 40_000).iter()) {
            frame.left += later.left;
            frame.right += later.right;
        }
        for frame in &mut samples[30_000..30_064] {
            *frame = StereoFrame {
                left: 3.0e38,
                right: 3.0e38,
            };
        }
        let source: Arc<[StereoFrame]> = samples.into();
        let mut voice = voice_at(&source, 1.0, 0.0, WarpMode::Realtime, 0, 0);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut position = 0u64;
        let mut loud_after_reset = 0u64;
        while position < 50_000 && std::time::Instant::now() < deadline {
            for p in position..position + 128 {
                let frame = voice.sample(p, p / 128);
                assert!(frame.left.is_finite() && frame.left.abs() < 1.0e6);
                if p > 36_000 && frame.left.abs() > 1.0e-3 {
                    loud_after_reset += 1;
                }
            }
            position += 128;
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            voice.resets_seen() >= 1,
            "the burst did not reset the algorithm"
        );
        assert_eq!(
            loud_after_reset, 0,
            "a voice fed runaway input published audio past the damage"
        );
        let renders = voice.renders();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(voice.renders(), renders, "a failed voice kept rendering");
    }

    /// M2: a jump to a prepared target plays from the seam buffer at once:
    /// no underrun in the window, and exactly the output of a voice restarted
    /// at that target.
    #[test]
    fn a_prepared_jump_plays_at_once_and_matches_a_restart() {
        let _serial = serial();
        let source = burst_source(80_000, 20_000);
        let target = 19_000u64;
        let mut reference = voice_at(&source, 1.0, 0.0, WarpMode::Offline, 0, target);
        let want = render(&mut reference, target, 4000);

        let mut voice = voice_at(&source, 1.0, 0.0, WarpMode::Realtime, 0, 0);
        voice.prepare_jump_to(target);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while voice.seam_frames_ready() < 4000 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            voice.seam_frames_ready() >= 4000,
            "the seam never became ready"
        );

        let _ = render(&mut voice, 0, 12_000);
        let before = voice.underruns();
        let got = render(&mut voice, target, 4000);
        assert_eq!(voice.underruns(), before, "a prepared jump underran");
        assert_eq!(bits(&got), bits(&want));
    }

    #[test]
    fn a_clip_entered_by_a_loop_wrap_uses_its_prepared_entry() {
        // A clip that starts inside a loop is re-entered on every lap. Without a
        // prepared entry, the re-entry jump finds no seam and primes from silence.
        let _serial = serial();
        let source = burst_source(80_000, 20_000);
        let run = |prepare: bool| {
            let mut voice = voice_at(&source, 1.0, 0.0, WarpMode::Realtime, 5_000, 0);
            let _ = render(&mut voice, 5_000, 12_000); // first lap, plays to 17000
            let _ = render(&mut voice, 0, 5_000); // loop wraps; clip not yet entered
            if prepare {
                voice.prepare_jump_to(0);
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                while voice.seam_frames_ready() < 4000 && std::time::Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            let _ = voice.sample(5_000, 5_000 / 128);
            voice.seam_window.is_some()
        };
        assert!(run(true), "the prepared entry was not used on re-entry");
        assert!(!run(false), "re-entry used a seam nobody prepared");
    }

    /// Rewinding to before a clip that has already played leaves its voice at the
    /// old position. The lane must restart it while the playhead approaches, so
    /// the clip's first frames (often a downbeat) are not lost to priming.
    #[test]
    fn a_rewound_clip_is_ready_before_the_playhead_reaches_it() {
        let _serial = serial();
        let source = burst_source(80_000, 1_000);
        let start = 30_000u64;
        let mut reference = voice_at(&source, 1.0, 0.0, WarpMode::Offline, start, start);
        let want = render(&mut reference, start, 4000);

        let voice = voice_at(&source, 1.0, 0.0, WarpMode::Realtime, start, 0);
        let shared = Arc::clone(&voice.job.shared);
        let clip = LaneClipSource::Warped(Box::new(voice));
        let mut lane = ClipLane::new(vec![clip]);
        let mut play = |from: u64, frames: u64| -> Vec<StereoFrame> {
            (from..from + frames)
                .map(|position| {
                    lane.block = position / 128;
                    lane.sample(position)
                })
                .collect()
        };
        let _ = play(start, 6_000);
        let _ = play(start - 12_000, 12_000);

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let ready = || {
            let produced = shared.produced.load(Ordering::Acquire);
            let request = shared.request.load(Ordering::Acquire);
            request & POSITION_MASK == 0
                && produced >> GENERATION_SHIFT == request >> GENERATION_SHIFT
                && produced & POSITION_MASK >= 4000
                && request >> GENERATION_SHIFT > 1
        };
        while !ready() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(ready(), "the clip was not restarted before its entry");
        let before = shared.underruns.load(Ordering::Relaxed);
        let got = play(start, 4000);
        assert_eq!(shared.underruns.load(Ordering::Relaxed), before);
        assert_eq!(bits(&got), bits(&want));
    }

    #[test]
    fn a_seam_only_serves_the_target_it_was_prepared_for() {
        let _serial = serial();
        let source = burst_source(80_000, 20_000);
        let mut voice = voice_at(&source, 1.0, 0.0, WarpMode::Realtime, 0, 0);
        let prepared = 19_000u64;
        voice.prepare_jump_to(prepared);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while voice.seam_frames_ready() < 4000 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            voice.seam_frames_ready() >= 4000,
            "the seam never became ready"
        );

        // A jump to another target must not use the seam prepared for A.
        let _ = render(&mut voice, 0, 1000);
        let _ = voice.sample(15_000, 15_000 / 128);
        assert!(voice.seam_window.is_none(), "a seam for A played at B");

        // Control: the prepared target does use it.
        let _ = render(&mut voice, 0, 1000);
        let _ = voice.sample(prepared, prepared / 128);
        assert!(
            voice.seam_window.is_some(),
            "the prepared target did not use its seam"
        );
    }

    #[test]
    fn one_prepared_loop_start_serves_every_wrap() {
        // A loop wrap is a jump to the loop start. One prepare covers every lap:
        // re-arming per wrap would replace the seam the wrap itself needs.
        let _serial = serial();
        let source = burst_source(80_000, 20_000);
        let target = 19_000u64;
        let mut reference = voice_at(&source, 1.0, 0.0, WarpMode::Offline, 0, target);
        let want = render(&mut reference, target, 4000);

        let mut voice = voice_at(&source, 1.0, 0.0, WarpMode::Realtime, 0, 0);
        voice.prepare_jump_to(target);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while voice.seam_frames_ready() < 4000 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            voice.seam_frames_ready() >= 4000,
            "the seam never became ready"
        );

        let _ = render(&mut voice, 0, 12_000);
        for lap in 0..4 {
            let before = voice.underruns();
            let got = render(&mut voice, target, 4000);
            assert_eq!(voice.underruns(), before, "lap {lap} underran");
            assert_eq!(bits(&got), bits(&want), "lap {lap} differs from a restart");
            // Play on past the wrap point so the next lap jumps back again.
            let _ = render(&mut voice, target + 4000, 6000);
        }
    }

    #[test]
    fn texture_matches_tonal_when_nothing_is_shifted() {
        // The tonality map only applies to a transpose, so at zero shift the limit
        // has no effect and Texture renders the same bits as Tonal.
        let _serial = serial();
        let source = burst_source(80_000, 20_000);
        let render_with = |hz: f32| {
            let mut voice = WarpedLaneClip::new(
                placement(0, 40_000, 0),
                Arc::clone(&source),
                RATE,
                WarpParams {
                    speed: 1.0,
                    semitones: 0.0,
                    seed: 9,
                    accurate_pitch: false,
                    tonality_hz: hz,
                },
                WarpMode::Offline,
                0,
            )
            .unwrap();
            render(&mut voice, 19_000, 8000)
        };
        assert_eq!(bits(&render_with(0.0)), bits(&render_with(1500.0)));
    }

    #[test]
    fn texture_tonality_limit_changes_the_shift_and_stays_finite() {
        let _serial = serial();
        let source = burst_source(80_000, 20_000);
        let render_with = |hz: f32| {
            let mut voice = WarpedLaneClip::new(
                placement(0, 40_000, 0),
                Arc::clone(&source),
                RATE,
                WarpParams {
                    speed: 1.0,
                    semitones: 5.0,
                    seed: 9,
                    accurate_pitch: false,
                    tonality_hz: hz,
                },
                WarpMode::Offline,
                0,
            )
            .unwrap();
            render(&mut voice, 19_000, 8000)
        };
        let tonal = render_with(0.0);
        let texture = render_with(1500.0);
        assert_ne!(bits(&tonal), bits(&texture), "the limit had no effect");
        assert!(
            texture
                .iter()
                .all(|f| f.left.is_finite() && f.right.is_finite())
        );
        assert!(
            texture.iter().any(|f| f.left.abs() > 1e-4),
            "texture is silent"
        );
    }

    #[test]
    fn frames_outside_the_clip_are_silent_and_reversed_playback_is_refused() {
        let _serial = serial();
        let source = burst_source(80_000, 20_000);
        let mut voice = voice_at(&source, 1.0, 0.0, WarpMode::Offline, 1000, 1000);
        assert_eq!(voice.sample(10, 0), StereoFrame::ZERO);
        assert_eq!(voice.sample(1000 + 60_000, 468), StereoFrame::ZERO);
        let mut reversed = placement(0, 1000, 0);
        reversed.play = ClipPlayback::new(true, 1.0);
        let error = WarpedLaneClip::new(
            reversed,
            Arc::clone(&source),
            RATE,
            WarpParams {
                speed: 1.0,
                semitones: 0.0,
                seed: 1,
                accurate_pitch: false,
                tonality_hz: 0.0,
            },
            WarpMode::Offline,
            0,
        );
        assert!(error.is_err());
    }

    #[test]
    fn dropping_releases_the_voice_and_stops_its_work() {
        let _serial = serial();
        let source = burst_source(80_000, 20_000);
        let before = lock(&LIVE).len();
        let began = std::time::Instant::now();
        for _ in 0..20 {
            let voice = voice_at(&source, 1.0, 0.0, WarpMode::Realtime, 0, 0);
            drop(voice);
        }
        assert_eq!(lock(&LIVE).len(), before);
        assert!(began.elapsed() < Duration::from_secs(5));
    }

    /// Writes a 16-bit stereo WAV with tonal material, an isolated burst
    /// starting at source frame 20 000 (silence on both sides) and tonal material again,
    /// then loads it both resident and streamed through the media cache.
    struct StreamedFixture {
        root: std::path::PathBuf,
        resident: Arc<[StereoFrame]>,
        asset: Arc<crate::media::AudioAsset>,
    }

    impl Drop for StreamedFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    impl StreamedFixture {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("rusty-warp-streamed-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            let path = root.join("source.wav");
            let mut wav = hound::WavWriter::create(
                &path,
                hound::WavSpec {
                    channels: 2,
                    sample_rate: RATE,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                },
            )
            .unwrap();
            let mut noise = 0x1234_5678u32;
            for frame in 0..120_000usize {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let tone = (std::f32::consts::TAU * 440.0 * frame as f32 / RATE as f32).sin();
                let jitter = (noise >> 16) as f32 / 65_536.0 - 0.5;
                let d = frame as i64 - 20_000;
                let (left, right) = if (18_000..22_000).contains(&frame) {
                    if (0..144).contains(&d) {
                        let w = (std::f32::consts::PI * (d + 1) as f32 / 146.0).sin();
                        let v = w * (std::f32::consts::TAU * 3000.0 * d as f32 / RATE as f32).cos();
                        (v * 0.7, v * 0.5)
                    } else {
                        (0.0, 0.0)
                    }
                } else {
                    (0.4 * tone + 0.1 * jitter, 0.3 * tone - 0.1 * jitter)
                };
                wav.write_sample((left * 32_000.0) as i16).unwrap();
                wav.write_sample((right * 32_000.0) as i16).unwrap();
            }
            wav.finalize().unwrap();
            let super::super::Source::Samples {
                frames: resident, ..
            } = crate::audio_file::decode_to_source(&path, RATE, 0).unwrap()
            else {
                panic!("expected resident source");
            };
            let mut loader =
                crate::media::MediaLoader::new(root.join("cache"), true).with_resident_threshold(0);
            let asset = loader.load(&path, RATE).unwrap();
            assert!(matches!(
                asset.as_ref(),
                crate::media::AudioAsset::Streamed(_)
            ));
            Self {
                root,
                resident,
                asset,
            }
        }

        fn streamed(&self) -> &crate::media::StreamedAsset {
            let crate::media::AudioAsset::Streamed(asset) = self.asset.as_ref() else {
                unreachable!()
            };
            asset
        }
    }

    /// Streamed/resident parity: a warped clip read from the streamed media
    /// cache renders the same bits as the same file held resident, for a
    /// ratio clip and a saved piecewise map (with an isolated attack), from the
    /// export start, after seeks, and in the realtime pre-roll.
    #[test]
    fn stretch_streamed_resident_parity() {
        let _serial = serial();
        let fixture = StreamedFixture::new("parity");
        let map = Arc::new(
            WarpPlaybackMap::new(vec![
                WarpMapPoint {
                    output_frame: 0,
                    source_frame: 0,
                },
                WarpMapPoint {
                    output_frame: 16_000,
                    source_frame: 20_000,
                },
                WarpMapPoint {
                    output_frame: 60_000,
                    source_frame: 68_400,
                },
            ])
            .unwrap()
            .with_authored_anchors(&[0, 16_000, 60_000])
            .unwrap(),
        );
        let ratio = WarpParams {
            speed: 1.3,
            semitones: 2.0,
            seed: 5,
            accurate_pitch: true,
            tonality_hz: 0.0,
        };
        let mapped = WarpParams {
            speed: 1.0,
            semitones: 2.0,
            seed: 7,
            accurate_pitch: true,
            tonality_hz: 0.0,
        };
        let cases = [
            (placement(1_000, 60_000, 5_000), ratio, None),
            (placement(1_000, 60_000, 0), mapped, Some(Arc::clone(&map))),
        ];
        for (placement, params, map) in cases {
            let resident = |mode, playhead| {
                match &map {
                    Some(map) => WarpedLaneClip::new_mapped(
                        placement,
                        Arc::clone(&fixture.resident),
                        RATE,
                        params,
                        mode,
                        playhead,
                        Arc::clone(map),
                    ),
                    None => WarpedLaneClip::new(
                        placement,
                        Arc::clone(&fixture.resident),
                        RATE,
                        params,
                        mode,
                        playhead,
                    ),
                }
                .unwrap()
            };
            let streamed = |mode, playhead| {
                WarpedLaneClip::new_streamed(
                    placement,
                    fixture.streamed(),
                    RATE,
                    params,
                    mode,
                    playhead,
                    map.clone(),
                )
                .unwrap()
            };
            let label = if map.is_some() { "mapped" } else { "ratio" };
            // Export: the whole clip, then seeks back and forward.
            let mut want_voice = resident(WarpMode::Offline, 0);
            let mut got_voice = streamed(WarpMode::Offline, 0);
            if map.is_some() {
                assert_eq!(lock(&got_voice.job.work).source.attacks.len(), 1);
                assert_eq!(lock(&want_voice.job.work).source.attacks.len(), 1);
            }
            let want = render(&mut want_voice, 1_000, 60_000);
            let got = render(&mut got_voice, 1_000, 60_000);
            assert!(want.iter().any(|f| f.left.abs() > 0.05), "{label}");
            assert_eq!(bits(&got), bits(&want), "{label} export");
            for target in [1_000 + 41_234u64, 1_000 + 7, 1_000 + 15_990] {
                let want = render(&mut want_voice, target, 6_000);
                let got = render(&mut got_voice, target, 6_000);
                assert_eq!(bits(&got), bits(&want), "{label} seek {target}");
            }
            assert_eq!(got_voice.underruns(), 0);
            assert!(!got_voice.worker_failed());
            // Realtime: the pre-roll seeded before publication is identical.
            let playhead = 1_000 + 33_333;
            let mut want_voice = resident(WarpMode::Realtime, playhead);
            let mut got_voice = streamed(WarpMode::Realtime, playhead);
            let want = render(&mut want_voice, playhead, 4_096);
            let got = render(&mut got_voice, playhead, 4_096);
            assert!(want.iter().any(|f| f.left.abs() > 0.05), "{label} realtime");
            assert_eq!(bits(&got), bits(&want), "{label} realtime pre-roll");
        }
    }

    /// A streamed read failure after construction fails the voice: the export
    /// returns an error and realtime plays silence, never unwarped audio.
    #[test]
    fn streamed_read_failure_fails_the_voice_and_the_export() {
        let _serial = serial();
        let truncate_cache = |fixture: &StreamedFixture| {
            let cache = std::fs::read_dir(fixture.root.join("cache"))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| path.extension().is_some_and(|ext| ext == "f32"))
                .unwrap();
            std::fs::OpenOptions::new()
                .write(true)
                .open(cache)
                .unwrap()
                .set_len(0)
                .unwrap();
        };
        let params = WarpParams {
            speed: 1.3,
            semitones: 0.0,
            seed: 5,
            accurate_pitch: false,
            tonality_hz: 0.0,
        };
        // Export: the seeded lead reads fine, later reads fail.
        let fixture = StreamedFixture::new("failure-export");
        let voice = WarpedLaneClip::new_streamed(
            placement(0, 60_000, 0),
            fixture.streamed(),
            RATE,
            params,
            WarpMode::Offline,
            0,
            None,
        )
        .unwrap();
        truncate_cache(&fixture);
        let mut builder = crate::graph::GraphBuilder::new(RATE);
        builder
            .add_node(crate::graph::NodeSpec::audio(
                1,
                super::super::Source::prepared_clip_lane(vec![
                    super::super::LaneClipSource::Warped(Box::new(voice)),
                ]),
            ))
            .add_node(crate::graph::NodeSpec::master(2));
        builder.route(1, 2, 1.0);
        let result =
            crate::offline::render_offline_checked(builder.build().unwrap(), 60_000, &[], |_| {
                Ok::<_, ()>(())
            });
        assert!(
            matches!(
                result,
                Err(crate::offline::OfflineRenderError::WarpWorkerFailed)
            ),
            "a streamed read failure must fail the export"
        );

        // Realtime: once the worker fails, the voice is silent.
        let fixture = StreamedFixture::new("failure-realtime");
        let mut voice = WarpedLaneClip::new_streamed(
            placement(0, 60_000, 0),
            fixture.streamed(),
            RATE,
            params,
            WarpMode::Realtime,
            0,
            None,
        )
        .unwrap();
        truncate_cache(&fixture);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut position = 0;
        while !voice.worker_failed() && std::time::Instant::now() < deadline {
            let _ = render(&mut voice, position, 256);
            position = (position + 256).min(59_000);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            voice.worker_failed(),
            "the streamed read failure was not seen"
        );
        let after = render(&mut voice, 40_000, 4_096);
        assert!(after.iter().all(|f| *f == StereoFrame::ZERO));
    }
}
