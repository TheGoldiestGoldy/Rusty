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
//!   the new clip-relative position. A prepared loop wrap reads the seam ring
//!   while the worker primes the main ring. An unprepared jump plays silence
//!   until ready in realtime, and waits in offline rendering.
//! * **Adapter resets**: the worker discards damaged output and restarts at
//!   the mapped position of the unwritten chunk.
//! * **Export start convention**: [`WarpMode::Offline`] always starts the voice
//!   at the clip's first frame, whatever the playhead. A jump during export is
//!   honoured, and gives the same bits as a voice created at that position.
//! * **Determinism**: the worker's output for a given start position and
//!   parameters is a pure function of the source (see `GridStretcher`), so an
//!   offline render never depends on thread timing.
//! * **Source support**: warped voices read resident, forward sources.
//!   The regular lane overlap fade has a silent partner for warped clips.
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
pub const MAX_WARP_SPEED: f64 = 2.0;

#[derive(Clone, Debug)]
pub struct WarpPlaybackMap {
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
                    format!("warp speed {speed:.2}× is outside 0.25–{MAX_WARP_SPEED}×"),
                ));
            }
        }
        Ok(Self {
            points: points.into(),
        })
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
}

struct Geometry {
    source_offset: u64,
    length: u64,
    params: WarpParams,
    map: Option<Arc<WarpPlaybackMap>>,
}

impl Geometry {
    fn source_at(&self, output: u64) -> u64 {
        if let Some(map) = self.map.as_ref() {
            return map
                .source_at(i128::from(output))
                .round()
                .clamp(0.0, u64::MAX as f64) as u64;
        }
        let speed = self
            .params
            .speed
            .clamp(daw_stretch::MIN_SPEED, daw_stretch::MAX_SPEED);
        self.source_offset + (output as f64 * speed).round() as u64
    }

    fn bounded_source<'a>(&self, source: &'a [StereoFrame]) -> &'a [StereoFrame] {
        let end = self
            .map
            .as_ref()
            .and_then(|map| map.points.last())
            .and_then(|anchor| usize::try_from(anchor.source_frame).ok())
            .unwrap_or(source.len());
        &source[..source.len().min(end)]
    }
}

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

/// The same renderer supplies both the main ring and a prepared loop seam.
struct WarpRenderer {
    adapter: GridStretcher,
    standby: GridStretcher,
    resets: u32,
    scheduled_quantum_output: i128,
    primed_speed: f64,
    fade: Option<Fade>,
    fade_old: [Vec<f32>; 2],
    fade_new: [Vec<f32>; 2],
    prime_scratch: [Vec<f32>; 2],
    left: Vec<f32>,
    right: Vec<f32>,
}

/// Worker-owned state, behind the job's mutex.
struct Work {
    source: Arc<[StereoFrame]>,
    geometry: Geometry,
    sample_rate: u32,
    renderer: WarpRenderer,
    // Allocated by the worker on the first seam request, then reused.
    seam_renderer: Option<WarpRenderer>,
    reset_streak: u32,
    seam_generation: u64,
    current: u64,
    generation: u64,
    write: u64,
    failed: bool,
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
    /// Identity of the source buffer (for graph state keys).
    pub(super) source_id: usize,
    params: WarpParams,
    mode: WarpMode,
    map_points: Option<Arc<[WarpMapPoint]>>,
    job: Arc<Job>,
    generation: u64,
    expected_position: u64,
    published: u64,
    last_block: Option<u64>,
    /// Control-thread generation counter for seam requests.
    seam_generation: u64,
    /// `(generation, target)` while a jump plays from the seam buffer.
    seam_window: Option<(u64, u64)>,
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
        Self::build(placement, source, sample_rate, params, mode, playhead, None)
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
        Self::build(
            placement,
            source,
            sample_rate,
            params,
            mode,
            playhead,
            Some(map),
        )
    }

    fn build(
        placement: LaneClipPlacement,
        source: Arc<[StereoFrame]>,
        sample_rate: u32,
        params: WarpParams,
        mode: WarpMode,
        playhead: u64,
        map: Option<Arc<WarpPlaybackMap>>,
    ) -> io::Result<Self> {
        if placement.play.reversed || placement.play.rate != 1.0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "warped clips carry their speed in WarpParams, not ClipPlayback",
            ));
        }
        let source_id = source.as_ptr() as usize;
        let length = placement.end_frame.saturating_sub(placement.start_frame);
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
        });
        let mut work = Work {
            source,
            geometry: Geometry {
                source_offset: placement.source_offset_frames,
                length,
                params,
                map,
            },
            sample_rate,
            renderer: WarpRenderer::new(sample_rate, params)?,
            seam_renderer: None,
            reset_streak: 0,
            seam_generation: 0,
            current: u64::MAX,
            generation: 0,
            write: first,
            failed: false,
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
        let map_points = work
            .geometry
            .map
            .as_ref()
            .map(|map| Arc::clone(&map.points));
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
        })
    }

    /// Callback frames that had to play silence because the worker was behind
    /// or still priming after a jump (always zero in [`WarpMode::Offline`]).
    pub fn underruns(&self) -> u32 {
        self.job.shared.underruns.load(Ordering::Relaxed)
    }

    pub fn underrun_counter(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.job.shared.underruns)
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
        self.map_points.as_deref()
    }

    /// Realtime safe: atomic loads and stores only.
    pub(super) fn sample(&mut self, position: u64, block: u64) -> StereoFrame {
        let Some(relative) = position
            .checked_sub(self.placement.start_frame)
            .filter(|relative| *relative < self.length())
        else {
            return StereoFrame::ZERO;
        };
        let shared = &self.job.shared;
        if position != self.expected_position {
            self.generation = (self.generation + 1) & 0xFFFF;
            self.seam_window = None;
            let seam = shared.seam_request.load(Ordering::Acquire);
            if seam >> GENERATION_SHIFT != 0 && seam & POSITION_MASK == relative {
                let ready = shared.seam_ready.load(Ordering::Acquire);
                if ready >> GENERATION_SHIFT == seam >> GENERATION_SHIFT
                    && ready & POSITION_MASK > 0
                {
                    self.seam_window = Some((seam >> GENERATION_SHIFT, relative));
                }
            }
            shared.consumed.store(relative, Ordering::Release);
            shared
                .request
                .store(pack(self.generation, relative), Ordering::Release);
            self.published = relative;
        }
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

    /// Prepares a standby algorithm at clip-relative frame `target`, so a later
    /// jump to exactly that frame can play from the seam buffer at once instead
    /// of waiting for priming. Control thread; does not allocate.
    pub fn prepare_jump_to(&mut self, target: u64) {
        self.seam_generation = next_generation(self.seam_generation);
        self.job.shared.seam_request.store(
            pack(self.seam_generation, target.min(self.length())),
            Ordering::Release,
        );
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
        lock(&self.job.work).renderer.resets
    }
}

impl Drop for WarpedLaneClip {
    fn drop(&mut self) {
        self.job.shared.stop.store(true, Ordering::Release);
        lock(&LIVE).retain(|job| !Arc::ptr_eq(job, &self.job));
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
            if !self
                .renderer
                .prime(&self.geometry, &self.source, self.write)
            {
                return self.fail(shared);
            }
            shared
                .produced
                .store(pack(self.generation, self.write), Ordering::Release);
            renders.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        let seam = shared.seam_request.load(Ordering::Acquire);
        if seam >> GENERATION_SHIFT != self.seam_generation {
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
        match self
            .renderer
            .render(&self.geometry, &self.source, self.write, n)
        {
            MappedRender::Complete => {}
            MappedRender::Reset => {
                // Restart the unwritten chunk without publishing damaged audio.
                self.reset_streak += 1;
                if self.reset_streak > MAX_RESET_RESTARTS
                    || !self
                        .renderer
                        .prime(&self.geometry, &self.source, self.write)
                {
                    return self.fail(shared);
                }
                renders.fetch_add(1, Ordering::Relaxed);
                return true;
            }
            MappedRender::Failed => return self.fail(shared),
        }
        for i in 0..n {
            let bits = (u64::from(self.renderer.left[i].to_bits()) << 32)
                | u64::from(self.renderer.right[i].to_bits());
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

    /// Fills the seam buffer for `target` (clip-relative). Leaves it not ready
    /// when the target is past the clip or the standby cannot start.
    fn prime_seam(&mut self, shared: &Shared, generation: u64, target: u64) {
        shared
            .seam_ready
            .store(pack(generation, 0), Ordering::Release);
        let count = (SEAM_FRAMES as u64).min(self.geometry.length.saturating_sub(target)) as usize;
        if count == 0 {
            return;
        }
        if self.seam_renderer.is_none() {
            self.seam_renderer = WarpRenderer::new(self.sample_rate, self.geometry.params).ok();
        }
        let Some(renderer) = self.seam_renderer.as_mut() else {
            return;
        };
        if !renderer.prime(&self.geometry, &self.source, target) {
            return;
        }
        let mut done = 0;
        while done < count {
            let n = CHUNK.min(count - done);
            if !matches!(
                renderer.render(&self.geometry, &self.source, target + done as u64, n),
                MappedRender::Complete
            ) {
                return;
            }
            for i in 0..n {
                let bits = (u64::from(renderer.left[i].to_bits()) << 32)
                    | u64::from(renderer.right[i].to_bits());
                shared.seam_ring[done + i].store(bits, Ordering::Relaxed);
            }
            done += n;
        }
        shared
            .seam_ready
            .store(pack(generation, count as u64), Ordering::Release);
    }

    fn fail(&mut self, shared: &Shared) -> bool {
        self.failed = true;
        shared.failed.store(true, Ordering::Release);
        false
    }
}

impl WarpRenderer {
    fn new(sample_rate: u32, params: WarpParams) -> io::Result<Self> {
        let make_adapter = || {
            let mut adapter = GridStretcher::new(2, sample_rate, params.seed)
                .map_err(|error| io::Error::other(error.to_string()))?;
            adapter.set_tonality_hz(params.tonality_hz);
            Ok::<_, io::Error>(adapter)
        };
        Ok(Self {
            adapter: make_adapter()?,
            standby: make_adapter()?,
            resets: 0,
            scheduled_quantum_output: 0,
            primed_speed: 1.0,
            fade: None,
            fade_old: std::array::from_fn(|_| vec![0.0; daw_stretch::QUANTUM]),
            fade_new: std::array::from_fn(|_| vec![0.0; daw_stretch::QUANTUM]),
            prime_scratch: std::array::from_fn(|_| vec![0.0; CHUNK]),
            left: vec![0.0; CHUNK],
            right: vec![0.0; CHUNK],
        })
    }

    fn prime(&mut self, geometry: &Geometry, source: &[StereoFrame], at: u64) -> bool {
        self.fade = None;
        let mut params = geometry.params;
        if let Some(map) = &geometry.map {
            params.speed = map.speed_for_quantum(i128::from(at));
        }
        let skip = compensation_frames(&self.adapter, params.speed);
        let started = prime_adapter(
            &mut self.adapter,
            geometry.bounded_source(source),
            params,
            skip,
            geometry.source_at(at),
            &mut self.left,
            &mut self.right,
        );
        self.resets = self.adapter.resets();
        if started {
            self.primed_speed = params.speed;
            self.scheduled_quantum_output =
                i128::from(at) + self.adapter.pending_output_frames() as i128;
        }
        started
    }

    fn render(
        &mut self,
        geometry: &Geometry,
        source: &[StereoFrame],
        at: u64,
        n: usize,
    ) -> MappedRender {
        let source = geometry.bounded_source(source);
        if let Some(map) = &geometry.map {
            let outcome = self.render_mapped(geometry, source, map, at, n);
            if !matches!(outcome, MappedRender::Complete) {
                return outcome;
            }
        } else if self
            .adapter
            .render(
                &mut [&mut self.left[..n], &mut self.right[..n]],
                |start, out| {
                    read_source(source, start, out);
                },
            )
            .is_err()
        {
            return MappedRender::Failed;
        }
        if self.adapter.resets() == self.resets {
            MappedRender::Complete
        } else {
            MappedRender::Reset
        }
    }

    /// Re-primes the standby stretcher at output frame `at` (speed `speed`)
    /// and starts the crossfade. Its skip uses the new speed, which removes the
    /// start-up error that a fixed skip leaves after a speed change.
    fn begin_fade(
        &mut self,
        geometry: &Geometry,
        source: &[StereoFrame],
        at: u64,
        speed: f64,
    ) -> bool {
        let skip = compensation_frames(&self.standby, speed);
        let mut params = geometry.params;
        params.speed = speed;
        // Own scratch: the chunk buffers already hold this chunk's pre-knot output.
        let [scratch_left, scratch_right] = &mut self.prime_scratch;
        if !prime_adapter(
            &mut self.standby,
            source,
            params,
            skip,
            geometry.source_at(at),
            scratch_left,
            scratch_right,
        ) {
            return false;
        }
        self.fade = Some(Fade {
            knot: at,
            quantum: i128::from(at) + self.standby.pending_output_frames() as i128,
            speed,
            resets: self.standby.resets(),
        });
        true
    }

    /// Renders `n` output frames from `base` on the mapped schedule,
    /// crossfading at speed knots. Fade boundaries are absolute output frames,
    /// so the output does not depend on how the worker chunks the render.
    fn render_mapped(
        &mut self,
        geometry: &Geometry,
        source: &[StereoFrame],
        map: &WarpPlaybackMap,
        base: u64,
        n: usize,
    ) -> MappedRender {
        let mut done = 0usize;
        while done < n {
            let at = base + done as u64;
            // Knot checks only on absolute quantum boundaries: a piece may start
            // mid-quantum when the chunk ends there, and must not check then.
            if self.fade.is_none() && at.is_multiple_of(daw_stretch::QUANTUM as u64) {
                let speed = map.speed_for_quantum(i128::from(at));
                if (speed / self.primed_speed - 1.0).abs() > KNOT_RATIO
                    && !self.begin_fade(geometry, source, at, speed)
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
                        |start, out| read_source(source, start, out),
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
                        |start, out| read_source(source, start, out),
                    );
                    let [new_left, new_right] = &mut self.fade_new;
                    let _ = self.standby.render_scheduled(
                        &mut [&mut new_left[..piece], &mut new_right[..piece]],
                        |_| {
                            let speed = map.speed_for_quantum(fade.quantum);
                            fade.quantum += daw_stretch::QUANTUM as i128;
                            speed
                        },
                        |start, out| read_source(source, start, out),
                    );
                    if self.adapter.resets() != self.resets || self.standby.resets() != fade.resets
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
                        std::mem::swap(&mut self.adapter, &mut self.standby);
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
}

/// Starts `adapter` at `source_frame` and discards `skip` output frames.
fn prime_adapter(
    adapter: &mut GridStretcher,
    source: &[StereoFrame],
    params: WarpParams,
    skip: usize,
    source_frame: u64,
    left: &mut [f32],
    right: &mut [f32],
) -> bool {
    let read = |start: u64, out: &mut [&mut [f32]]| read_source(source, start, out);
    if adapter
        .start(source_frame, params.speed, params.semitones, read)
        .is_err()
    {
        return false;
    }
    let resets = adapter.resets();
    let mut remaining = skip;
    while remaining > 0 {
        let n = remaining.min(CHUNK);
        if adapter
            .render(&mut [&mut left[..n], &mut right[..n]], read)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::ClipPlayback;
    use daw_core::CrossfadeCurve;

    const RATE: u32 = 48_000;

    /// The voice cap and the idle-cost assertions read process-wide state, so
    /// tests in this module run one at a time.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn serial() -> MutexGuard<'static, ()> {
        lock(&TEST_LOCK)
    }

    fn placement(start: u64, length: u64, offset: u64) -> LaneClipPlacement {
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
    fn burst_source(frames: usize, centre: usize) -> Arc<[StereoFrame]> {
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
            tonality_hz: 0.0,
        };
        WarpedLaneClip::build(
            placement(start, 60_000, 0),
            Arc::clone(source),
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
        let Work {
            renderer,
            geometry,
            source,
            ..
        } = &mut *work;
        let at = 8_000;
        let source_frame = geometry.source_at(at);
        assert_eq!(source_frame, 24_000);
        assert!(renderer.prime(geometry, source, at));
        let adapter = &renderer.adapter;
        let expected_skip =
            (adapter.input_latency() as f64 / 3.0 + adapter.output_latency() as f64).round() as u64;
        let quanta = expected_skip.div_ceil(daw_stretch::QUANTUM as u64);
        assert_eq!(adapter.quantum_index(), quanta);
        assert_eq!(
            adapter.source_position(),
            source_frame + quanta * daw_stretch::QUANTUM as u64 * 3
        );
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
            },
            WarpMode::Offline,
            0,
            map,
        )
        .unwrap();
        let mut work = lock(&voice.job.work);
        let Work {
            renderer,
            geometry,
            source,
            write,
            ..
        } = &mut *work;
        assert!(renderer.prime(geometry, source, *write));
        let pending = renderer.adapter.pending_output_frames() as i128;
        assert!(
            pending > 0,
            "priming left nothing buffered; the test would be vacuous"
        );
        assert_eq!(
            renderer.scheduled_quantum_output,
            i128::from(*write) + pending,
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
        while heard == 0 && p + 128 < target + 11_000 && std::time::Instant::now() < deadline {
            heard += check(&mut voice, p, 128, &after, target);
            p += 128;
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(heard > 0, "audio never arrived after the jump");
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
    fn prepared_mapped_jump_matches_restart_across_a_speed_knot() {
        let _serial = serial();
        let target = 11_037;
        let mut samples = burst_source(90_000, 12_500).to_vec();
        for (frame, other) in samples.iter_mut().zip(burst_source(90_000, 17_000).iter()) {
            frame.left += other.left;
            frame.right += other.right;
        }
        let source: Arc<[StereoFrame]> = samples.into();
        let map = Arc::new(
            WarpPlaybackMap::new(vec![
                WarpMapPoint {
                    output_frame: 0,
                    source_frame: 0,
                },
                WarpMapPoint {
                    output_frame: 12_000,
                    source_frame: 12_000,
                },
                WarpMapPoint {
                    output_frame: 60_000,
                    source_frame: 84_000,
                },
            ])
            .unwrap(),
        );
        let build = |mode| {
            WarpedLaneClip::new_mapped(
                placement(0, 60_000, 0),
                Arc::clone(&source),
                RATE,
                WarpParams {
                    speed: 1.0,
                    semitones: 2.0,
                    seed: 3,
                    tonality_hz: 0.0,
                },
                mode,
                0,
                Arc::clone(&map),
            )
            .unwrap()
        };
        let mut reference = build(WarpMode::Offline);
        let _ = render(&mut reference, 0, 128);
        let want = render(&mut reference, target, 4_000);
        assert!(want.iter().any(|frame| frame.left.abs() > 0.05));

        let mut voice = build(WarpMode::Realtime);
        voice.prepare_jump_to(target);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while voice.seam_frames_ready() < 4_000 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(voice.seam_frames_ready() >= 4_000);
        let _ = render(&mut voice, 0, 128);
        let got = render(&mut voice, target, 4_000);
        assert_eq!(voice.underruns(), 0);
        assert_eq!(bits(&got), bits(&want));
    }

    #[test]
    fn mapped_source_end_hides_unrelated_audio_that_follows_it() {
        let _serial = serial();
        let end = 20_000;
        let dry = burst_source(40_000, 19_900);
        let mut loud = dry.to_vec();
        for frame in &mut loud[end..] {
            *frame = StereoFrame {
                left: 0.75,
                right: -0.75,
            };
        }
        let map = Arc::new(
            WarpPlaybackMap::new(vec![
                WarpMapPoint {
                    output_frame: 0,
                    source_frame: 0,
                },
                WarpMapPoint {
                    output_frame: end as u64,
                    source_frame: end as u64,
                },
            ])
            .unwrap(),
        );
        let build = |source| {
            WarpedLaneClip::new_mapped(
                placement(0, end as u64, 0),
                source,
                RATE,
                WarpParams {
                    speed: 1.0,
                    semitones: 3.0,
                    seed: 3,
                    tonality_hz: 0.0,
                },
                WarpMode::Offline,
                0,
                Arc::clone(&map),
            )
            .unwrap()
        };
        let quiet_only = render(&mut build(dry), 0, end as u64);
        let loud_tail = render(&mut build(loud.into()), 0, end as u64);
        assert!(quiet_only.iter().any(|frame| frame.left.abs() > 0.05));
        assert_eq!(bits(&quiet_only), bits(&loud_tail));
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
}
