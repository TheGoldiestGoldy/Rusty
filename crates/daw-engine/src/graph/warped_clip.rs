// SPDX-License-Identifier: GPL-3.0-or-later
//! Non-destructive time-stretch / pitch-shift clip voice (brief 240, slice 3).
//!
//! The expensive algorithm never runs on the audio callback. A worker thread
//! owns a [`GridStretcher`] and renders the clip, in timeline order, into a ring
//! indexed by clip-relative output frame. The callback only reads that ring
//! (a few atomic loads per frame) and publishes how far it has played so the
//! worker knows how far ahead to run.
//!
//! * **Seek / loop wrap / restart**: the callback bumps a generation and posts
//!   the new clip-relative position. Until the worker has primed there (pre-roll
//!   plus discarding the start-up part, off the callback) the voice outputs
//!   silence rather than stale audio. Realtime playback therefore has a short
//!   dropout after a jump; offline rendering waits instead.
//! * **Determinism**: the worker's output for a given start position and
//!   parameters is a pure function of the source (see `GridStretcher`), so an
//!   offline render never depends on thread timing.
//! * **Not supported yet**: reversed playback, loop-seam crossfades (the seam
//!   partner is silent), streamed or disk-backed sources and mid-clip tempo
//!   ramps (slice 5). Resident sources only.
//!
//! Build and drop on the control thread: construction allocates and spawns,
//! dropping joins the worker.

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

use daw_stretch::GridStretcher;

use super::{LaneClipPlacement, StereoFrame};

/// Ring length in clip-relative output frames (power of two).
const RING_FRAMES: usize = 1 << 15;
/// How far ahead of the callback the worker keeps the ring filled.
const LEAD_FRAMES: u64 = 8192;
/// Frames the worker renders per step.
const CHUNK: usize = 256;
/// Slack kept between the writer and the slot the callback may still read.
const MARGIN: u64 = 1024;
/// The callback republishes its position at least this often (and per block).
const PUBLISH_EVERY: u64 = 64;
const GENERATION_SHIFT: u32 = 48;
const POSITION_MASK: u64 = (1 << GENERATION_SHIFT) - 1;

/// How a warped clip is rendered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
}

fn pack(generation: u64, position: u64) -> u64 {
    ((generation & 0xFFFF) << GENERATION_SHIFT) | (position & POSITION_MASK)
}

struct Shared {
    ring: Box<[AtomicU64]>,
    /// `generation << 48 | next unwritten clip-relative frame`.
    produced: AtomicU64,
    /// `generation << 48 | clip-relative frame to (re)start at`.
    request: AtomicU64,
    /// Clip-relative frame the callback has reached.
    consumed: AtomicU64,
    stop: AtomicBool,
    underruns: AtomicU32,
}

struct Geometry {
    source_offset: u64,
    length: u64,
    params: WarpParams,
}

/// One prepared, warped Arrangement voice.
pub struct WarpedLaneClip {
    pub(super) placement: LaneClipPlacement,
    /// Identity of the source buffer (for graph state keys).
    pub(super) source_id: usize,
    params: WarpParams,
    mode: WarpMode,
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    generation: u64,
    expected_position: u64,
    published: u64,
    last_block: Option<u64>,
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
    /// Builds the voice and starts priming at `playhead` (or the clip start if
    /// the playhead is elsewhere). Control thread only: allocates and spawns.
    pub fn new(
        placement: LaneClipPlacement,
        source: Arc<[StereoFrame]>,
        sample_rate: u32,
        params: WarpParams,
        mode: WarpMode,
        playhead: u64,
    ) -> io::Result<Self> {
        if placement.play.reversed || placement.play.rate != 1.0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "warped clips carry their speed in WarpParams, not ClipPlayback",
            ));
        }
        let source_id = source.as_ptr() as usize;
        let length = placement.end_frame.saturating_sub(placement.start_frame);
        let adapter = GridStretcher::new(2, sample_rate, params.seed)
            .map_err(|error| io::Error::other(error.to_string()))?;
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
            underruns: AtomicU32::new(0),
        });
        let geometry = Geometry {
            source_offset: placement.source_offset_frames,
            length,
            params,
        };
        let worker = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("rusty-warp".into())
                .spawn(move || run_worker(&shared, adapter, &source, &geometry))?
        };
        Ok(Self {
            placement,
            source_id,
            params,
            mode,
            shared,
            worker: Some(worker),
            generation: 1,
            expected_position,
            published: first,
            last_block: None,
        })
    }

    /// Callback frames that had to play silence because the worker was behind
    /// or still priming after a jump (always zero in [`WarpMode::Offline`]).
    pub fn underruns(&self) -> u32 {
        self.shared.underruns.load(Ordering::Relaxed)
    }

    pub(super) fn params(&self) -> WarpParams {
        self.params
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
            self.generation = (self.generation + 1) & 0xFFFF;
            self.shared.consumed.store(relative, Ordering::Release);
            self.shared
                .request
                .store(pack(self.generation, relative), Ordering::Release);
            self.published = relative;
        }
        self.expected_position = position.saturating_add(1);
        if self.last_block != Some(block) || relative.abs_diff(self.published) >= PUBLISH_EVERY {
            self.last_block = Some(block);
            self.published = relative;
            self.shared.consumed.store(relative, Ordering::Release);
        }
        let pcm = loop {
            let produced = self.shared.produced.load(Ordering::Acquire);
            if produced >> GENERATION_SHIFT == self.generation
                && relative < (produced & POSITION_MASK)
            {
                let bits =
                    self.shared.ring[relative as usize % RING_FRAMES].load(Ordering::Relaxed);
                break StereoFrame {
                    left: f32::from_bits((bits >> 32) as u32),
                    right: f32::from_bits(bits as u32),
                };
            }
            if self.mode == WarpMode::Realtime
                || self.worker.as_ref().is_none_or(JoinHandle::is_finished)
            {
                self.shared.underruns.fetch_add(1, Ordering::Relaxed);
                break StereoFrame::ZERO;
            }
            std::thread::yield_now();
        };
        self.placement.apply_envelope(pcm, position)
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
}

impl Drop for WarpedLaneClip {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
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

fn run_worker(
    shared: &Shared,
    mut adapter: GridStretcher,
    source: &[StereoFrame],
    geometry: &Geometry,
) {
    let mut left = vec![0.0f32; CHUNK];
    let mut right = vec![0.0f32; CHUNK];
    let mut current = u64::MAX;
    let mut generation = 0;
    let mut write = 0u64;
    let skip = compensation_frames(&adapter, geometry.params.speed);
    while !shared.stop.load(Ordering::Acquire) {
        let request = shared.request.load(Ordering::Acquire);
        if request != current {
            current = request;
            generation = request >> GENERATION_SHIFT;
            write = request & POSITION_MASK;
            let first = geometry.source_offset
                + (write as f64
                    * geometry
                        .params
                        .speed
                        .clamp(daw_stretch::MIN_SPEED, daw_stretch::MAX_SPEED))
                .round() as u64;
            let started = adapter.start(
                first,
                geometry.params.speed,
                geometry.params.semitones,
                |start, out| read_source(source, start, out),
            );
            if started.is_err() {
                return;
            }
            let mut remaining = skip;
            while remaining > 0 {
                let n = remaining.min(CHUNK);
                let _ = adapter.render(&mut [&mut left[..n], &mut right[..n]], |start, out| {
                    read_source(source, start, out)
                });
                remaining -= n;
                if shared.stop.load(Ordering::Acquire) {
                    return;
                }
            }
            shared
                .produced
                .store(pack(generation, write), Ordering::Release);
            continue;
        }
        let consumed = shared.consumed.load(Ordering::Acquire);
        let end = (consumed + LEAD_FRAMES)
            .min(consumed + RING_FRAMES as u64 - MARGIN)
            .min(geometry.length);
        if write >= end {
            std::thread::sleep(Duration::from_micros(300));
            continue;
        }
        let n = CHUNK.min((end - write) as usize);
        let _ = adapter.render(&mut [&mut left[..n], &mut right[..n]], |start, out| {
            read_source(source, start, out)
        });
        for i in 0..n {
            let bits = (u64::from(left[i].to_bits()) << 32) | u64::from(right[i].to_bits());
            shared.ring[(write as usize + i) % RING_FRAMES].store(bits, Ordering::Relaxed);
        }
        write += n as u64;
        shared
            .produced
            .store(pack(generation, write), Ordering::Release);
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

    fn clip(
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
        };
        WarpedLaneClip::new(
            placement(start, 60_000, 0),
            Arc::clone(source),
            RATE,
            params,
            mode,
            playhead,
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
            let mut voice = clip(&source, speed, semitones, WarpMode::Offline, 0, 0);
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
        let source = burst_source(80_000, 20_000);
        for (speed, semitones) in [(1.0, 0.0), (0.8, 2.0), (0.4, 0.0), (1.3, -5.0)] {
            let mut voice = clip(&source, speed, semitones, WarpMode::Offline, 500, 500);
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

    /// A jump (seek, or a loop wrap back to an earlier frame) must give the
    /// same bits as a voice created at that position.
    #[test]
    fn jumps_reproduce_a_voice_created_there() {
        let source = burst_source(80_000, 20_000);
        for (speed, semitones) in [(1.0, 2.0), (0.4, 0.0)] {
            let mut voice = clip(&source, speed, semitones, WarpMode::Offline, 1000, 1000);
            let _ = render(&mut voice, 1000, 3000);
            for target in [1000 + 30_000u64, 1000 + 100, 1000] {
                let got = render(&mut voice, target, 4000);
                let mut fresh = clip(&source, speed, semitones, WarpMode::Offline, 1000, target);
                let want = render(&mut fresh, target, 4000);
                assert_eq!(bits(&got), bits(&want), "speed {speed} target {target}");
            }
        }
    }

    /// In realtime mode a jump may play silence while the worker primes, but
    /// never stale or wrong audio: every frame is either silent or exactly the
    /// offline result for that position, and the right audio arrives.
    #[test]
    fn realtime_jumps_are_silent_or_right_never_stale() {
        let source = burst_source(80_000, 20_000);
        let mut reference = clip(&source, 1.0, 0.0, WarpMode::Offline, 0, 0);
        let before = render(&mut reference, 0, 12_000);
        // After a jump the voice restarts there, so its reference is a voice
        // created at the target, not the continuous render.
        let target = 19_000u64;
        let mut restarted = clip(&source, 1.0, 0.0, WarpMode::Offline, 0, target);
        let after = render(&mut restarted, target, 11_000);
        let mut voice = clip(&source, 1.0, 0.0, WarpMode::Realtime, 0, 0);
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

    #[test]
    fn frames_outside_the_clip_are_silent_and_reversed_playback_is_refused() {
        let source = burst_source(80_000, 20_000);
        let mut voice = clip(&source, 1.0, 0.0, WarpMode::Offline, 1000, 1000);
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
            },
            WarpMode::Offline,
            0,
        );
        assert!(error.is_err());
    }

    #[test]
    fn dropping_stops_the_worker_promptly() {
        let source = burst_source(80_000, 20_000);
        let began = std::time::Instant::now();
        for _ in 0..20 {
            let voice = clip(&source, 1.0, 0.0, WarpMode::Realtime, 0, 0);
            drop(voice);
        }
        assert!(began.elapsed() < Duration::from_secs(5));
    }
}
